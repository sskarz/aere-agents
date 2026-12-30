// Changed for Aere Agents: new here.
//! An agent's own question: a raised sheet in the message box's place with a row per choice, a row for the person's own words, and Skip.
//! Questions that still wait show as sheets behind it. With several choices allowed the rows are ticked and Next sends them. ‹ › go back to an
//! earlier question and forward again.
//!
//! Keys: a number or ↑ ↓ only puts the mark on a choice, Return picks the marked one, any other key takes the mark away, so typing meant for
//! something else never answers. ⌘Return sends what is picked or typed. ← → are ‹ ›. Esc stops the turn.

use super::run::{Step, split_recommended};
use super::{AskForm, Goes};
use crate::buttons::{self};
use crate::command_text::words_on_a_line;
use crate::press::ClaimsPress as _;
use crate::reader::{Says as _, press};
use crate::theme::Palette;
use gpui_kit::assets::IconName;
use gpui_kit::component::input::{Escape, Input, MoveUp};
use gpui_kit::component::{Disableable as _, Icon, h_flex, v_flex};
use gpui_kit::{
    Animation, AnimationExt as _, AnyElement, App, BoxShadow, Context, Div, FontWeight, Hsla,
    InteractiveElement as _, IntoElement, KeyDownEvent, ParentElement as _, Pixels, Rems,
    SharedString, Stateful, StatefulInteractiveElement as _, Styled as _, Window, div,
    prelude::FluentBuilder as _, px, relative, rems, rgb,
};
use loft_protocol::{DecisionKind, Question, RequestId, RequestKind};
use std::time::Duration;

const PAD: f32 = 14.;
/// The questions still to come, as sheets behind this one: at most so many, each so much higher and narrower.
const BEHIND: usize = 2;
const PEEK_STEP: f32 = 7.;
const PEEK_INSET: f32 = 14.;
/// A row's face, and the room around it: it rises under the pointer and has its lip under it.
const ROW_RADIUS: f32 = 13.;
const ROW_HEIGHT: f32 = 46.;
const KEY_SIDE: f32 = 26.;
const RISE: f32 = 2.;
const COMES: Duration = Duration::from_millis(160);
/// A number so soon after other typing belongs to that ("use option 2").
const TYPING: Duration = Duration::from_millis(500);
/// A row that agents could make as long as they like shows so many characters.
pub(crate) const TEXT: usize = 1200;
const LABEL: usize = 200;
const DETAIL: usize = 400;
const HEADER: usize = 80;

/// A size in points at the usual size of the app's words, growing with them.
pub(crate) fn points(size: f32) -> Rems {
    rems(size / 14.)
}

/// What a raised row on a sheet is painted with.
#[derive(Clone, Copy)]
pub(super) struct Paint {
    row: Hsla,
    pub edge: Hsla,
    lip: Hsla,
    picked: Hsla,
    tint: Hsla,
    key_edge: Hsla,
}

impl Paint {
    pub fn of(p: &Palette) -> Self {
        let hex = |of: u32| Hsla::from(rgb(of));
        let paper = hex(if p.dark { 0x1d1d1b } else { 0xfffdf8 });
        if p.background != paper {
            // One of the other themes.
            return Self {
                row: p.elevated,
                edge: p.border,
                lip: p.border,
                picked: p.muted,
                tint: p.red.opacity(0.14),
                key_edge: p.faint_foreground,
            };
        }
        let [row, edge, lip, picked, tint, key_edge] = match p.dark {
            true => [0x292926, 0x3a3935, 0x121211, 0x34332f, 0x3a2422, 0x4d4b46],
            false => [0xffffff, 0xe2ded3, 0xd3cec1, 0xf4f1e8, 0xfbece8, 0xbdb9af],
        }
        .map(hex);
        Self {
            row,
            edge,
            lip,
            picked,
            tint,
            key_edge,
        }
    }
}

/// A question's words without the marks for code and bold: a card has neither. Marks that stand for themselves stay: `**` in code, or in
/// a path.
pub(super) fn without_marks(text: &str) -> String {
    let mut parts: Vec<&str> = text.split('`').collect();
    // One that is alone stays.
    let alone = (parts.len().is_multiple_of(2))
        .then(|| parts.pop())
        .flatten();
    let mut out = String::with_capacity(text.len());
    for (at, part) in parts.into_iter().enumerate() {
        if at % 2 == 0 {
            out.push_str(&without_bold(part));
        } else {
            out.push_str(part);
        }
    }
    if let Some(last) = alone {
        out.push('`');
        out.push_str(&without_bold(last));
    }
    out
}

fn without_bold(text: &str) -> String {
    let is_beside =
        |c: Option<char>| c.is_none_or(|c| !c.is_alphanumeric() && !"/*\\.".contains(c));
    let is_word = |c: Option<char>| c.is_some_and(|c| !c.is_whitespace() && !"/*\\".contains(c));
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find("**") {
        let (before, marked) = (&rest[..at], &rest[at + 2..]);
        let begins = is_beside(before.chars().next_back().or(out.chars().next_back()))
            && is_word(marked.chars().next());
        let end = begins.then(|| marked.find("**")).flatten();
        out.push_str(before);
        match end {
            Some(end) if is_word(marked[..end].chars().next_back()) => {
                out.push_str(&marked[..end]);
                rest = &marked[end + 2..];
            }
            _ => {
                out.push_str("**");
                rest = marked;
            }
        }
    }
    out.push_str(rest);
    out
}

/// The soft shadow of a card that asks.
pub(crate) fn soft_shadow(dark: bool) -> Vec<BoxShadow> {
    let ink = Hsla::from(rgb(0x151515));
    [
        (1., 3., if dark { 0.4 } else { 0.1 }),
        (5., 12., if dark { 0.6 } else { 0.2 }),
    ]
    .map(|(drop, blur, alpha)| {
        BoxShadow::new(px(0.), px(drop), ink.opacity(alpha)).blur_radius(px(blur))
    })
    .to_vec()
}

/// A sheet of paper with a drawn edge and a soft shadow, under what the (`relative`) element holds.
pub(crate) fn paper(p: &Palette) -> Div {
    div()
        .absolute()
        .top_0()
        .left_0()
        .size_full()
        .rounded(px(aere_ink::Corners::Card.radius()))
        .bg(p.background)
        .child(crate::ink::outline(aere_ink::Corners::Card, p.foreground))
}

/// How a row stands.
#[derive(Clone, Copy, Default)]
struct Stands {
    is_marked: bool,
    is_picked: bool,
}

/// The raised face of a row. `group`: what it rises with when the pointer is on it.
fn face(group: Option<SharedString>, stands: Stands, paint: Paint, p: &Palette) -> Stateful<Div> {
    let lip = move |drop: f32| vec![BoxShadow::new(px(0.), px(drop), paint.lip)];
    let ink = p.foreground;
    let is_dark_edge = stands.is_marked || stands.is_picked;
    h_flex()
        .id("face")
        .relative()
        .min_h(px(ROW_HEIGHT))
        .items_center()
        .rounded(px(ROW_RADIUS))
        .border_1()
        .border_color(if is_dark_edge { ink } else { paint.edge })
        .bg(if stands.is_picked {
            paint.picked
        } else {
            paint.row
        })
        .shadow(lip(RISE))
        .when(stands.is_marked, |d| {
            d.top(px(-RISE)).shadow(lip(2. * RISE))
        })
        .when_some(group, |d, group| {
            d.group_hover(group.clone(), move |d| {
                d.top(px(-RISE)).shadow(lip(2. * RISE)).border_color(ink)
            })
            .group_active(group, move |d| {
                d.top(px(RISE)).shadow(vec![]).border_color(ink)
            })
        })
}

/// The key cap at the left of a row.
fn key_cap(
    group: Option<SharedString>,
    is_filled: bool,
    paint: Paint,
    p: &Palette,
) -> Stateful<Div> {
    let (ink, on_ink) = (p.foreground, p.background);
    div()
        // Without one the pointer wouldn't colour the number.
        .id("key")
        .flex_none()
        .size(px(KEY_SIDE))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(8.))
        .border_1()
        .text_size(points(12.5))
        .font_weight(FontWeight::SEMIBOLD)
        .map(|d| match is_filled {
            true => d.bg(ink).border_color(ink).text_color(on_ink),
            false => d
                .bg(p.background)
                .border_color(paint.key_edge)
                // A key's front edge.
                .border_b(px(3.))
                .text_color(p.muted_foreground),
        })
        .when_some(group, |d, group| {
            d.group_hover(group, move |d| {
                d.bg(ink)
                    .border_color(ink)
                    .border_b(px(1.))
                    .text_color(on_ink)
            })
        })
}

fn tick_box(group: SharedString, is_ticked: bool, is_marked: bool, p: &Palette) -> Div {
    let ink = p.foreground;
    let is_dark = is_ticked || is_marked;
    div()
        .flex_none()
        .w(px(KEY_SIDE))
        .flex()
        .justify_center()
        .child(
            div()
                .size(px(20.))
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(6.))
                .border(px(1.5))
                .border_color(if is_dark { ink } else { p.muted_foreground })
                .bg(p.background)
                .group_hover(group, move |d| d.border_color(ink))
                .when(is_ticked, |d| {
                    let tick = Icon::new(IconName::Check).size(px(16.));
                    d.child(tick.text_color(p.red))
                }),
        )
}

/// One of the arrows beside "1 of 3".
fn arrow_button(icon: IconName, is_enabled: bool, p: &Palette) -> Stateful<Div> {
    let ink = p.foreground;
    let name = match icon {
        IconName::ChevronLeft => "back",
        _ => "forward",
    };
    div()
        .id(name)
        .says_quietly(match icon {
            IconName::ChevronLeft => "Question before",
            _ => "Next question",
        })
        .flex_none()
        .size(px(24.))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(7.))
        .text_color(p.muted_foreground)
        .child(Icon::new(icon).size(px(15.)))
        .map(|d| match is_enabled {
            true => d.cursor_pointer().hover(move |d| d.text_color(ink)),
            false => d.opacity(0.35),
        })
}

/// The least height of an answer to a permission.
const ANSWER_HEIGHT: f32 = 36.;

/// One of the answers to what an agent wants to be allowed, or to its plan: a row with its number, and all of its words. The number is
/// only for the eye: no key answers.
pub(crate) fn answer(
    id: impl Into<SharedString>,
    number: usize,
    words: impl Into<SharedString>,
    is_on: bool,
    p: &Palette,
) -> Stateful<Div> {
    let (id, paint, words) = (id.into(), Paint::of(p), words.into());
    let group = is_on.then(|| id.clone());
    let said = words.clone();
    div()
        .id(id.clone())
        .group(id)
        .says_quietly(said)
        .aria_position_in_set(number)
        .max_w_full()
        .px(px(1.))
        .pt(px(3.))
        .pb(px(6.))
        .map(|d| match is_on {
            true => d.cursor_pointer(),
            false => d.opacity(0.5),
        })
        .claims_press()
        .child(
            face(group.clone(), Stands::default(), paint, p)
                .min_h(px(ANSWER_HEIGHT))
                .pl(px(6.))
                .pr(px(11.))
                .gap(px(9.))
                .child(key_cap(group, false, paint, p).child(format!("{number}")))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .py(px(6.))
                        .text_size(points(13.5))
                        .line_height(relative(1.25))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(words),
                ),
        )
}

/// Whether a window is too low for a row for each answer.
pub(crate) fn is_low(window: Pixels) -> bool {
    window < px(560.)
}

/// Every [`answer`] under the one before, or beside each other where there is no room for that.
pub(crate) fn answers(all: Vec<Stateful<Div>>, is_low: bool) -> Div {
    let all = all.into_iter().map(press::answers);
    match is_low {
        true => h_flex().flex_wrap().gap_x(px(buttons::GAP)).children(all),
        false => v_flex().w_full().children(all),
    }
}

impl AskForm {
    /// The request as [`crate::just_came`] knows it. Each of several questions comes anew: a press meant for one doesn't answer the next.
    pub(crate) fn seen_as(&self) -> RequestId {
        match self.run.at() {
            0 => self.request.id.clone(),
            at => RequestId(format!("{}#{at}", self.request.id)),
        }
    }

    /// The agent's turn waits on it. What it asked with `ask_person` holds nothing up, so the message box stays under it.
    pub(crate) fn holds_turn(&self) -> bool {
        self.is_its_own && !self.request.is_ask_person()
    }

    /// It stands where the message box was, so it has the Stop button.
    pub(crate) fn stands_for_box(&self) -> bool {
        self.box_was_empty == Some((self.run.at(), true))
    }

    /// Whether this question takes the message box's place: decided when it comes, by whether something is in the box, and given up when
    /// something is put in there.
    pub(crate) fn meets_box(&mut self, is_empty: bool) {
        let at = self.run.at();
        match self.box_was_empty {
            Some((asked, was_empty)) if asked == at => {
                self.box_was_empty = Some((at, was_empty && is_empty));
            }
            _ => {
                let is_question = self.request.kind == RequestKind::Question;
                let takes_it = is_question && self.holds_turn() && is_empty;
                self.box_was_empty = Some((at, takes_it));
            }
        }
    }

    /// The keys go to it: to the field when an answer can only be typed.
    pub(crate) fn take_keys(&self, window: &mut Window, cx: &mut App) {
        let only_words = (self.run.question()).is_some_and(|q| q.options.is_empty());
        match self.other.get(self.run.at()) {
            Some(field) if only_words => field.update(cx, |field, cx| field.focus(window, cx)),
            _ => window.focus(&self.focus, cx),
        }
    }

    fn own(&self, cx: &App) -> String {
        let field = self.other.get(self.run.at());
        field.map_or(String::new(), |field| field.read(cx).value().to_string())
    }

    /// After an answer: the next question is there, or all of them go to the agent.
    fn stepped(
        &mut self,
        from: usize,
        step: Option<Step>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(step) = step else {
            return;
        };
        // What was given stands in its field; a secret nowhere.
        let before = self.run.own_before(from).to_owned();
        self.other[from].update(cx, |field, cx| field.set_value(before, window, cx));
        self.marked = None;
        if step == Step::Moved {
            return self.moved(true, window, cx);
        }
        match self.run.reply() {
            None => self.send(DecisionKind::Deny, None, cx),
            Some(answers) => {
                let reply = loft_protocol::RequestReply {
                    answers,
                    message: None,
                };
                self.send(DecisionKind::AllowOnce, Some(reply), cx);
            }
        }
    }

    /// Another question is on the screen.
    fn moved(&mut self, is_next: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.marked = None;
        self.came += 1;
        self.came_from_behind = is_next;
        let has_keys = self.focus.contains_focused(window, cx)
            || (self.other.iter()).any(|f| {
                let field = gpui_kit::Focusable::focus_handle(f.read(cx), cx);
                field.contains_focused(window, cx)
            });
        if has_keys {
            self.take_keys(window, cx);
        }
        cx.notify();
    }

    pub(super) fn pick(&mut self, option: usize, window: &mut Window, cx: &mut Context<Self>) {
        if self.sent {
            return;
        }
        let from = self.run.at();
        let step = self.run.pick(option);
        self.stepped(from, step, window, cx);
        cx.notify();
    }

    /// Next or Send, Return in the field, ⌘Return.
    pub(super) fn press_send(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let own = self.own(cx);
        if self.sent || !self.run.shows_send(&own) {
            return;
        }
        let from = self.run.at();
        let words = self.run.words(&own);
        let step = self.run.answer(words);
        self.stepped(from, step, window, cx);
    }

    /// An answer that was written in the message box, with what they had begun on the card.
    pub(super) fn answer_with(
        &mut self,
        text: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut words = self.run.beside_a_message(&self.own(cx));
        words.push(text);
        let from = self.run.at();
        let step = self.run.answer(words);
        self.stepped(from, step, window, cx);
    }

    fn skip(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.sent {
            return;
        }
        let from = self.run.at();
        let step = self.run.skip();
        self.stepped(from, step, window, cx);
    }

    /// Which question it is, and of how many.
    fn place(&self) -> (usize, usize) {
        match &self.among {
            Some(among) => (among.at, among.count),
            None => (self.run.at(), self.run.count()),
        }
    }

    fn is_last(&self) -> bool {
        let (at, count) = self.place();
        at + 1 >= count
    }

    fn can_go_back(&self) -> bool {
        self.place().0 > 0
    }

    fn can_go_on(&self, own: &str) -> bool {
        match &self.among {
            Some(among) => among.was_asked && !self.is_last(),
            None => self.run.can_go_on(own),
        }
    }

    /// To the question before or after it, which that machine shows then.
    fn turn_there(&mut self, back: bool, cx: &mut Context<Self>) {
        let chat = self.request.thread_id.clone();
        let (Some(among), Some((machine, chat))) = (&self.among, chat.is_there()) else {
            return;
        };
        let act = loft_protocol::MachineAct::Move {
            chat: chat.into(),
            request: among.request.clone(),
            back,
        };
        self.sent = true;
        self.open_again(cx);
        let form = cx.weak_entity();
        self.store.update(cx, |s, cx| {
            s.act_there(machine, act, cx, move |s, result, cx| {
                let Err(why) = result else { return };
                s.fail(why, cx);
                _ = form.update(cx, |form, cx| {
                    form.sent = false;
                    cx.notify();
                });
            });
        });
        cx.notify();
    }

    fn go_back(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.among.is_some() {
            if self.can_go_back() && !self.sent {
                self.turn_there(true, cx);
            }
            return;
        }
        let from = self.run.at();
        if self.sent || self.run.back().is_none() {
            return;
        }
        // A secret that wasn't sent is not kept anywhere.
        if self.run.questions()[from].secret {
            self.other[from].update(cx, |field, cx| field.set_value("", window, cx));
        }
        self.moved(false, window, cx);
    }

    fn go_on(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let own = self.own(cx);
        if self.sent || !self.can_go_on(&own) {
            return;
        }
        if self.among.is_some() {
            // Changed since: that is the answer now, as below.
            return match self.run.words(&own).is_empty() {
                true => self.turn_there(false, cx),
                false => self.press_send(window, cx),
            };
        }
        let from = self.run.at();
        let words = self.run.words(&own);
        let is_new = self.run.is_changed(&own);
        let step = match is_new {
            // Changed since: that is the answer now, not the one from before.
            true => self.run.answer(words),
            false => self.run.keep(),
        };
        self.stepped(from, step, window, cx);
    }

    fn stop_turn(&mut self, cx: &mut Context<Self>) {
        let thread = self.request.thread_id.clone();
        self.store.update(cx, |s, cx| s.interrupt(thread, cx));
    }

    fn mark(&mut self, option: Option<usize>, cx: &mut Context<Self>) {
        self.marked = option;
        if let Some(option) = option {
            // (The question's own words are the first there, or the second.)
            let goes = (self.among.as_ref()).map_or(Goes::Open, |among| among.goes);
            let before = 1 + usize::from(matches!(goes, Goes::ToAgent | Goes::ToTool));
            self.rows.scroll_to_item(option + before);
        }
        cx.notify();
    }

    /// A key while the sheet itself has the keyboard, not its field. Answers whether it was for the sheet.
    pub(super) fn on_key(
        &mut self,
        e: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(question) = self.run.question() else {
            return false;
        };
        let (choices, takes_words) = (question.options.len(), question.allow_other);
        let now = cx.background_executor().now();
        match e.keystroke.key.as_str() {
            "tab" => return false,
            "escape" if self.holds_turn() => self.stop_turn(cx),
            "escape" => return false,
            "down" => {
                let next = self.marked.map_or(0, |marked| marked + 1);
                if next < choices {
                    self.mark(Some(next), cx);
                } else if takes_words {
                    self.mark(None, cx);
                    let field = &self.other[self.run.at()];
                    field.update(cx, |field, cx| field.focus(window, cx));
                }
            }
            "up" if choices > 0 => {
                let marked = self.marked.unwrap_or(choices).saturating_sub(1);
                self.mark(Some(marked), cx);
            }
            "left" => self.go_back(window, cx),
            "right" => self.go_on(window, cx),
            "enter" => {
                // (Held down from before it isn't a press on this question.)
                if let Some(marked) = self.marked.filter(|_| !e.is_held) {
                    self.pick(marked, window, cx);
                }
            }
            key => {
                let is_typing = (self.typed_at).is_some_and(|at| now.duration_since(at) < TYPING);
                let number = key.parse::<usize>().ok();
                let choice = number.and_then(|n| n.checked_sub(1));
                match choice.filter(|choice| *choice < choices && !is_typing) {
                    Some(choice) => self.mark(Some(choice), cx),
                    None => {
                        self.typed_at = Some(now);
                        self.mark(None, cx);
                    }
                }
            }
        }
        true
    }

    /// What the footer says, the longest that fits first.
    fn hints(&self, has_keys: bool, in_field: bool, question: &Question) -> Vec<String> {
        // (A form on the coordinator's card leaves the keys where they are.)
        if !self.is_its_own {
            return Vec::new();
        }
        if self.run.was_asked() && question.secret {
            return vec!["› keeps your earlier answer".into()];
        }
        let send = match self.is_last() {
            true => "to send",
            false => "to go on",
        };
        if question.options.is_empty() || in_field {
            return vec![format!("⏎ {send}")];
        }
        let pick = match question.multi_select {
            true => "Pick any",
            false => "Pick one",
        };
        if !has_keys {
            return vec![pick.into()];
        }
        let all = crate::keymap::display("secondary-enter");
        match question.multi_select {
            true => vec![
                format!("{pick} · ↑ ↓ to move · ⏎ to tick · {all} {send}"),
                format!("{pick} · {all} {send}"),
                pick.into(),
            ],
            false => vec![
                format!("{pick} · ↑ ↓ to move · ⏎ to pick"),
                "↑ ↓ ⏎ to pick".into(),
                pick.into(),
            ],
        }
    }

    fn header(&self, question: &Question, p: &Palette, cx: &mut Context<Self>) -> Div {
        let title = words_on_a_line(&question.question, TEXT);
        let topic = words_on_a_line(&question.header, HEADER);
        let own = self.own(cx);
        let (at, count) = self.place();
        let asker = div()
            .min_w_0()
            .truncate()
            .text_size(points(12.5))
            .font_weight(FontWeight::SEMIBOLD);
        let asker = match !self.is_its_own {
            // From there to the thread that asks. The name stands alone: in a sentence it could pass for the app's words.
            true => {
                let asker = asker
                    .id(SharedString::from(format!("ask-who-{}", self.request.id)))
                    .says(format!("Open {}", self.agent))
                    .text_color(p.muted_foreground)
                    .cursor_pointer()
                    .hover(|d| d.underline())
                    .on_click(cx.listener(|this, _, _, cx| this.open_thread(cx)));
                asker.child(self.agent.clone()).into_any_element()
            }
            false => asker
                .flex_none()
                .child(format!("{} asks", self.agent))
                .into_any_element(),
        };
        h_flex()
            .h(px(28.))
            .gap(px(6.))
            .items_center()
            .children(
                (self.harness.clone())
                    .map(|agent| crate::brand::agent_logo(agent.as_str(), px(17.), p)),
            )
            .child(asker)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(points(12.5))
                    .text_color(p.muted_foreground)
                    .when(topic != title, |d| d.child(topic)),
            )
            .when(count > 1, |d| {
                let place = format!("{} of {count}", at + 1);
                let back = arrow_button(IconName::ChevronLeft, self.can_go_back(), p);
                let on = arrow_button(IconName::ChevronRight, self.can_go_on(&own), p);
                #[cfg(all(test, feature = "test-support"))]
                let (back, on) = (
                    back.debug_selector(|| "question back".into()),
                    on.debug_selector(|| "question on".into()),
                );
                let back = back
                    .claims_press()
                    .on_click(cx.listener(|this, _, window, cx| this.go_back(window, cx)));
                let on = on
                    .claims_press()
                    .on_click(cx.listener(|this, _, window, cx| this.go_on(window, cx)));
                d.child(
                    h_flex()
                        .flex_none()
                        .mr(px(-4.))
                        .items_center()
                        .child(back)
                        .child(
                            div()
                                .px(px(2.))
                                .text_size(points(12.))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(p.muted_foreground)
                                .child(place),
                        )
                        .child(on),
                )
            })
    }

    fn choice(
        &self,
        option: usize,
        question: &Question,
        paint: Paint,
        p: &Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let choice = &question.options[option];
        let (label, is_recommended) = split_recommended(&choice.label);
        let label = without_marks(&words_on_a_line(label, LABEL));
        let detail = without_marks(&words_on_a_line(&choice.description, DETAIL));
        let stands = Stands {
            is_marked: self.marked == Some(option),
            is_picked: self.run.is_picked(option),
        };
        let place = format!("ask-{}-{}-{option}", self.request.id, self.run.at());
        let mut said = format!("{}. {label}", option + 1);
        if is_recommended {
            said.push_str(", recommended");
        }
        let group = SharedString::from(place.clone());
        let is_lit = stands.is_marked;
        let key = match question.multi_select {
            true => tick_box(group.clone(), stands.is_picked, is_lit, p).into_any_element(),
            false => key_cap(Some(group.clone()), is_lit || stands.is_picked, paint, p)
                .child(format!("{}", option + 1))
                .into_any_element(),
        };
        let words = v_flex()
            .flex_1()
            .min_w_0()
            .py(px(9.))
            .gap(px(1.))
            .child(
                h_flex()
                    .flex_wrap()
                    .gap_x(px(8.))
                    .gap_y(px(2.))
                    .items_center()
                    .child(
                        div()
                            .min_w_0()
                            .text_size(points(13.5))
                            .line_height(relative(1.25))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(label),
                    )
                    .when(is_recommended, |d| {
                        d.child(
                            div()
                                .flex_none()
                                .h(px(17.))
                                .px(px(7.))
                                .flex()
                                .items_center()
                                .rounded_full()
                                .bg(paint.tint)
                                .text_color(p.red)
                                .text_size(points(10.5))
                                .font_weight(FontWeight::SEMIBOLD)
                                .child("Recommended"),
                        )
                    }),
            )
            .when(!detail.is_empty(), |d| {
                d.child(
                    div()
                        .text_size(points(12.))
                        .line_height(relative(1.3))
                        .text_color(p.muted_foreground)
                        .child(detail.clone()),
                )
            });
        let row = div()
            .id(SharedString::from(place))
            .says_quietly(said)
            .aria_description(detail.clone())
            .map(|d| match question.multi_select {
                true => d
                    .role(gpui_kit::Role::CheckBox)
                    .aria_toggled(stands.is_picked.into()),
                false if stands.is_picked => d.aria_value("picked"),
                false if stands.is_marked => d.aria_value("marked"),
                false => d,
            })
            .group(group.clone())
            .px(px(1.))
            .pt(px(3.))
            .pb(px(6.))
            .cursor_pointer()
            .claims_press();
        #[cfg(all(test, feature = "test-support"))]
        let row = row.debug_selector(move || format!("choice {option}"));
        row.child(
            face(Some(group.clone()), stands, paint, p)
                .pl(px(9.))
                .pr(px(11.))
                .gap(px(11.))
                .child(key)
                .child(words)
                .when(!question.multi_select, |d| {
                    // One press picks it.
                    let arrow = Icon::new(IconName::ArrowRight).size(px(16.));
                    d.child(
                        div()
                            .flex_none()
                            .w(px(16.))
                            .child(arrow)
                            .when(!is_lit, |d| {
                                d.invisible().group_hover(group, |d| d.visible())
                            }),
                    )
                }),
        )
        .on_click(cx.listener(move |this, _, window, cx| {
            if this.is_its_own {
                window.focus(&this.focus, cx);
            }
            this.pick(option, window, cx)
        }))
        .into_any_element()
    }

    /// The last row: a pencil (a lock for a secret) and a field for an answer that isn't among the choices.
    fn own_words(
        &self,
        question: &Question,
        in_field: bool,
        paint: Paint,
        p: &Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let field = &self.other[self.run.at()];
        let stands = Stands {
            is_picked: false,
            is_marked: false,
        };
        let icon = match question.secret {
            true => IconName::Lock,
            false => IconName::Pencil,
        };
        let key = key_cap(None, false, paint, p).child(Icon::new(icon).size(px(14.)));
        let row = div().px(px(1.)).pt(px(3.)).pb(px(6.));
        #[cfg(all(test, feature = "test-support"))]
        let row = row.debug_selector(|| "own words".into());
        row.capture_action(cx.listener(|this, _: &MoveUp, window, cx| {
            // Back to the choices, on the last one.
            let choices = this.run.question().map_or(0, |q| q.options.len());
            if let Some(last) = choices.checked_sub(1) {
                cx.stop_propagation();
                window.focus(&this.focus, cx);
                this.mark(Some(last), cx);
            }
        }))
        .capture_action(cx.listener(|this, _: &Escape, _, cx| {
            if this.holds_turn() && !this.ignores_key(cx) {
                cx.stop_propagation();
                this.stop_turn(cx);
            }
        }))
        .child(
            face(None, stands, paint, p)
                .when(in_field, |d| d.border_color(p.foreground))
                .pl(px(9.))
                .pr(px(4.))
                .gap(px(3.))
                .child(key)
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_size(points(13.5))
                        .font_weight(FontWeight::MEDIUM)
                        .relative()
                        .child(Input::new(field).appearance(false))
                        .children(press::field()),
                ),
        )
        .when(question.secret, |d| {
            d.child(
                div()
                    .pl(px(47.))
                    .pt(px(5.))
                    .text_size(points(11.5))
                    .text_color(p.muted_foreground)
                    .child(crate::reader::text(
                        "Hidden as you type, never shown in the chat",
                    )),
            )
        })
        .into_any_element()
    }

    fn footer(&self, hint: Option<String>, p: &Palette, cx: &mut Context<Self>) -> Div {
        let own = self.own(cx);
        let id = &self.request.id;
        let is_multi = self.run.question().is_some_and(|q| q.multi_select);
        let count = self.run.words(&own).len();
        let verb = match self.is_last() {
            true => "Send",
            false => "Next",
        };
        let label = match is_multi && count > 0 {
            true => format!("{verb} · {count} picked"),
            false => verb.to_owned(),
        };
        let skip = buttons::bare(SharedString::from(format!("{id}-skip")))
            .tab_stop(false)
            .label("Skip");
        #[cfg(all(test, feature = "test-support"))]
        let skip = skip.debug_selector(|| "skip".into());
        let send = buttons::main(SharedString::from(format!("{id}-send")));
        #[cfg(all(test, feature = "test-support"))]
        let send = send.debug_selector(|| "send answers".into());
        h_flex()
            .h(px(34.))
            .gap(px(4.))
            .items_center()
            .when(self.stands_for_box(), |d| {
                let stop = buttons::stop(
                    "question-stop",
                    30.,
                    "Stop (Esc)",
                    p,
                    cx.listener(|this, _, _, cx| this.stop_turn(cx)),
                );
                let stop = stop.ml(px(-2.)).mr(px(2.));
                #[cfg(all(test, feature = "test-support"))]
                let stop = stop.debug_selector(|| "question stop".into());
                d.child(press::answers(stop))
            })
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(points(11.5))
                    .text_color(p.muted_foreground)
                    .children(hint),
            )
            .when(self.request.options.contains(&DecisionKind::Deny), |d| {
                let skip = skip.tooltip("Don't answer; the agent goes on without it.");
                d.child(press::answers(skip.on_click(
                    cx.listener(|this, _, window, cx| this.skip(window, cx)),
                )))
            })
            .when(self.run.shows_send(&own), |d| {
                let send = send.label(label).disabled(count == 0 || self.sent);
                d.child(press::answers(send.on_click(
                    cx.listener(|this, _, window, cx| this.press_send(window, cx)),
                )))
            })
    }

    pub(super) fn render_question(
        &mut self,
        most: Pixels,
        p: &Palette,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(question) = self.run.question().cloned() else {
            return div().into_any_element();
        };
        let paint = Paint::of(p);
        let has_keys = self.focus.is_focused(window);
        let in_field = self.other.get(self.run.at()).is_some_and(|field| {
            gpui_kit::Focusable::focus_handle(field.read(cx), cx).is_focused(window)
        });
        if !has_keys {
            self.marked = None;
        }
        // (Where another machine puts a secret is a line of its own. What the agent says doesn't run on from it.)
        let goes = (self.among.as_ref()).map_or(Goes::Open, |among| among.goes);
        let its_words = || without_marks(&words_on_a_line(&question.question, TEXT));
        let lines: Vec<String> = match goes {
            Goes::Stored => (question.question.split('\n'))
                .map(|line| words_on_a_line(line, TEXT))
                .collect(),
            _ => vec![its_words()],
        };
        // Said by us, before words that may say something else.
        let to_agent = match goes {
            Goes::ToAgent => Some("Goes to the agent"),
            Goes::ToTool => Some("Goes to the agent\u{2019}s tool"),
            Goes::Stored | Goes::Open => None,
        };
        let to_agent = to_agent.map(|words| {
            (div().flex_none().px(px(1.)).pb(px(2.)))
                .debug_selector(|| "goes to the agent".into())
                .text_size(px(12.))
                .text_color(p.muted_foreground)
                .child(crate::reader::text(words))
        });
        let hint = self.fitting(self.hints(has_keys, in_field, &question), window);
        let mut rows = v_flex()
            .id(SharedString::from(format!("ask-rows-{}", self.request.id)))
            .w_full()
            .max_h(most)
            .overflow_y_scroll()
            .track_scroll(&self.rows)
            .children(to_agent)
            .child(
                crate::ink::title(17.)
                    .id("the question")
                    .flex_none()
                    .px(px(1.))
                    .pb(px(5.))
                    .children(lines.into_iter().enumerate().map(|(at, line)| {
                        // (Each by itself for a reader too.)
                        let line = div().id(at).heads(line.clone(), 2).w_full().child(line);
                        line.when(goes == Goes::Stored && at == 0, |d| {
                            d.debug_selector(|| "where it goes".into())
                                .font_family(p.mono.clone())
                                .text_size(p.mono_size)
                                .not_italic()
                        })
                    })),
            );
        for option in 0..question.options.len() {
            rows = rows.child(self.choice(option, &question, paint, p, cx));
        }
        if question.allow_other {
            rows = rows.child(self.own_words(&question, in_field, paint, p, cx));
        }
        let width = self.width.clone();
        let sheet = v_flex()
            .relative()
            .w_full()
            .px(px(PAD))
            .py(px(10.))
            .child(paper(p).shadow(soft_shadow(p.dark)))
            // (How wide it is says which hint fits the next time.)
            .child(
                gpui_kit::canvas(
                    move |bounds, window, _| {
                        if (width.get() - f32::from(bounds.size.width)).abs() > 0.5 {
                            width.set(f32::from(bounds.size.width));
                            window.request_animation_frame();
                        }
                    },
                    |_, _, _, _| {},
                )
                .absolute()
                .size_full(),
            )
            .children(crate::reader::is_on(window).then(|| self.told(&question)))
            .child(self.header(&question, p, cx))
            .child(rows.mt(px(4.)))
            .child(self.footer(hint, p, cx).mt(px(6.)));
        let (at, count) = self.place();
        let behind = (count.saturating_sub(at + 1)).min(BEHIND);
        let sheets = div()
            .relative()
            .w_full()
            .pt(px(behind as f32 * PEEK_STEP))
            // The furthest first; the sheet covers all but their tops.
            .children((1..=behind).rev().map(|step| {
                div()
                    .absolute()
                    .top(px((behind - step) as f32 * PEEK_STEP))
                    .left(px(step as f32 * PEEK_INSET))
                    .right(px(step as f32 * PEEK_INSET))
                    .h(px(60.))
                    .child(paper(p))
            }))
            .child(sheet);
        if cx.reduce_motion() || !self.is_its_own {
            return sheets.into_any_element();
        }
        // It rises into place; the next question comes forward from the sheets behind.
        let (rise, from) = match self.came_from_behind {
            true => (-PEEK_STEP, 0.5),
            false => (10., 0.),
        };
        let id = SharedString::from(format!("ask-comes-{}-{}", self.request.id, self.came));
        let comes = Animation::new(COMES).with_easing(gpui_kit::ease_out_quint());
        div()
            .relative()
            .child(sheets)
            .with_animation(id, comes, move |d, along| {
                d.opacity(from + (1. - from) * along)
                    .top(px(rise * (1. - along)))
            })
            .into_any_element()
    }

    /// For a screen reader: the next question (the first is told by the chat), and the choice that the keys went to.
    fn told(&self, question: &Question) -> impl IntoElement + use<> {
        let marked = (self.marked).and_then(|at| Some((at, question.options.get(at)?)));
        let (at, count) = self.place();
        let words = match marked {
            Some((at, choice)) => {
                let (label, _) = split_recommended(&choice.label);
                format!(
                    "{}. {}",
                    at + 1,
                    without_marks(&words_on_a_line(label, LABEL))
                )
            }
            None if at > 0 => {
                let words = without_marks(&words_on_a_line(&question.question, DETAIL));
                format!("{} of {count}: {words}", at + 1)
            }
            None => String::new(),
        };
        let id = SharedString::from(format!("ask-told-{}", self.request.id));
        crate::reader::tells(id, words, false)
    }

    /// The first of `hints` that has room in the footer.
    fn fitting(&self, hints: Vec<String>, window: &Window) -> Option<String> {
        // (Skip, Stop and Send beside it.)
        let room = match self.width.get() {
            0. => return hints.into_iter().last(),
            width => width - 2. * PAD - 60. - 40. - 90.,
        };
        let size = points(11.5).to_pixels(window.rem_size());
        hints.into_iter().find(|hint| {
            let run = window.text_style().to_run(hint.len());
            let text = SharedString::from(hint.clone());
            let line = window.text_system().shape_line(text, size, &[run], None);
            f32::from(line.width) + 6. <= room
        })
    }

    fn open_thread(&mut self, cx: &mut Context<Self>) {
        let thread = self.request.thread_id.clone();
        (self.store).update(cx, |s, cx| s.select_thread(thread, cx));
    }
}

#[test]
fn marks_for_code_and_bold_are_left_out() {
    for (text, plain) in [
        ("Use `serde` or **miniserde**?", "Use serde or miniserde?"),
        ("2 ** 3 and a ` alone", "2 ** 3 and a ` alone"),
        ("**Delete** it?", "Delete it?"),
        ("Delete build/`**`/x `**`?", "Delete build/**/x **?"),
        ("Delete a/**/x and b/**/y?", "Delete a/**/x and b/**/y?"),
        ("2 ** 3 ** 4", "2 ** 3 ** 4"),
        ("(**both** `**x**`)", "(both **x**)"),
        ("", ""),
    ] {
        assert_eq!(without_marks(text), plain);
    }
}
