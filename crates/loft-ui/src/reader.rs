// Changed for Aere Agents: new here.
//! What a screen reader (VoiceOver, Narrator, Orca) is told, and the keyboard on controls drawn by hand.
//!
//! GPUI tells a reader only of what has an id and a role, never of plain text. gpui-kit's buttons, fields and menus say what they are; what
//! is drawn by hand says it with [`Says`], and the words of a chat stand once more, unseen, over what is drawn ([`words`]).
//!
//! Words that only a reader needs are made only while one is on ([`is_on`]).

#[cfg(all(test, feature = "test-support"))]
pub(crate) mod stand_in;
#[cfg(all(test, feature = "test-support"))]
mod tests;

use gpui_kit::accesskit::{Action, Live};
use gpui_kit::{
    AnyElement, App, Div, ElementId, InteractiveElement as _, IntoElement as _, MouseButton,
    ParentElement as _, Role, SharedString, Stateful, StatefulInteractiveElement as _, Styled as _,
    Window, div, px,
};
use markdown::mdast::Node;
use std::sync::Arc;

/// Whether a reader is on: only then is there a tree, and words for it.
pub(crate) fn is_on(window: &Window) -> bool {
    window.is_a11y_active()
}

thread_local! {
    static ON: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Told by each window as it draws itself, for what is drawn without one at hand.
pub(crate) fn sees(window: &Window) {
    ON.set(is_on(window));
}

/// For a control that shows only while the pointer is on its `group`: a reader has no pointer, and what isn't drawn can't be pressed.
pub(crate) fn under_pointer<E: gpui_kit::Styled + gpui_kit::InteractiveElement>(
    control: E,
    group: impl Into<SharedString>,
) -> E {
    match ON.get() {
        true => control,
        false => control.invisible().group_hover(group, |d| d.visible()),
    }
}

/// What something drawn by hand is.
pub(crate) trait Says: Sized {
    /// Something that can be pressed, and what a reader calls it. Tab gets there, Return and Space press it; a click leaves the keyboard where
    /// it was, as gpui-kit's buttons do.
    fn says(self, name: impl Into<SharedString>) -> Self;
    /// The same, but not on Tab's way: a menu's row, or one that arrows go to.
    fn says_quietly(self, name: impl Into<SharedString>) -> Self;
    /// The same as [`Says::says`] for what unfolds something.
    fn unfolds(self, name: impl Into<SharedString>, is_open: bool) -> Self;
    /// What it says is a heading, `level` 1 for the page's own.
    fn heads(self, words: impl Into<SharedString>, level: usize) -> Self;
    /// Plain words, for a reader.
    fn reads(self, words: impl Into<SharedString>) -> Self;
    /// The arrow keys are on this one of a list, and the keyboard stays in the field above it: it is told.
    fn has_mark(self, is_on: bool, words: impl Into<SharedString>) -> Self;
    /// A part of the window: what is in it stands under this name.
    fn holds(self, name: impl Into<SharedString>) -> Self;
}

impl Says for Stateful<Div> {
    fn says(self, name: impl Into<SharedString>) -> Self {
        self.says_quietly(name)
            .tab_index(0)
            .focus_visible(|d| d.shadow(ring()))
    }

    fn says_quietly(self, name: impl Into<SharedString>) -> Self {
        self.role(Role::Button)
            .aria_label(name)
            .on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default())
    }

    fn unfolds(self, name: impl Into<SharedString>, is_open: bool) -> Self {
        self.says(name).aria_expanded(is_open)
    }

    fn heads(self, words: impl Into<SharedString>, level: usize) -> Self {
        self.role(Role::Heading).aria_label(words).aria_level(level)
    }

    fn reads(self, words: impl Into<SharedString>) -> Self {
        self.role(Role::Label).aria_value(words)
    }

    fn has_mark(self, is_on: bool, words: impl Into<SharedString>) -> Self {
        self.children((is_on && ON.get()).then(|| tells("mark", words, false)))
    }

    fn holds(self, name: impl Into<SharedString>) -> Self {
        self.role(Role::Group).aria_label(name)
    }
}

/// What a control is called by what stands beside the pointer: without its keys, "Stop (esc)".
pub(crate) fn called(tip: &str) -> SharedString {
    tip.split(" (").next().unwrap_or(tip).to_owned().into()
}

/// Around a field of several lines that is one of many controls: Tab goes on to the next one, as in the other fields, and writes nothing.
pub(crate) fn lets_tab_go<E: gpui_kit::InteractiveElement>(field: E) -> E {
    use gpui_kit::component::input::{IndentInline, OutdentInline};
    fn goes(to: &str, window: &mut Window, cx: &mut App) {
        // (By its name: gpui-kit keeps its own way through a window, which stays inside of a dialog, to itself.)
        let Ok(next) = cx.build_action(to, None) else {
            return;
        };
        cx.stop_propagation();
        window.dispatch_action(next, cx);
    }
    field
        .capture_action(|_: &IndentInline, window, cx| goes("root::Tab", window, cx))
        .capture_action(|_: &OutdentInline, window, cx| goes("root::TabPrev", window, cx))
}

/// Inside the edge of what has the keyboard: grey enough for a light and a dark window, and without moving anything.
pub(crate) fn ring() -> Vec<gpui_kit::BoxShadow> {
    vec![gpui_kit::BoxShadow {
        color: gpui_kit::hsla(0., 0., 0.5, 1.),
        offset: gpui_kit::point(px(0.), px(0.)),
        blur_radius: px(0.),
        spread_radius: px(2.),
        inset: true,
    }]
}

/// A part of a text, as a reader goes through it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Part {
    Heading(usize, String),
    Words(String),
    /// Its words, and where it goes.
    Link(String, String),
}

/// The title of a dialog: plain words that a reader finds too.
pub(crate) fn title(words: impl Into<SharedString>) -> Stateful<Div> {
    let words = words.into();
    div().id("title").heads(words.clone(), 1).child(words)
}

/// Plain words that a reader finds too, the only ones with this in their place.
pub(crate) fn text(words: impl Into<SharedString>) -> Stateful<Div> {
    let words = words.into();
    div().id("text").reads(words.clone()).child(words)
}

/// So much of a text is told. An agent can write any amount.
const MOST_PARTS: usize = 400;
const MOST_LETTERS: usize = 20_000;

/// Markdown without its marks, a paragraph at a time. A link comes right after the words it stands in.
pub(crate) fn parts(text: &str) -> Vec<Part> {
    // One that is slow to read as Markdown, or too deep, is told as it is written.
    if !crate::named::is_soon_read(text) || crate::media::is_too_much(text) {
        let written = text.split("\n\n").filter(|words| !words.trim().is_empty());
        let parts = written.take(MOST_PARTS);
        return parts.map(|words| Part::Words(bounded(words))).collect();
    }
    let options = markdown::ParseOptions::gfm();
    let mut parts = Vec::new();
    match markdown::to_mdast(text, &options) {
        Ok(Node::Root(root)) => root.children.iter().for_each(|node| part(node, &mut parts)),
        _ => parts.push(Part::Words(bounded(text))),
    }
    parts.truncate(MOST_PARTS);
    parts
}

thread_local! {
    /// The parts of what is shown: a window that draws itself again doesn't read all of it again.
    static READ: std::cell::RefCell<std::collections::HashMap<u64, Arc<Vec<Part>>>> = Default::default();
}

/// Whether anything was read for a reader since it was asked last.
#[cfg(all(test, feature = "test-support"))]
pub(crate) fn has_read() -> bool {
    READ.with_borrow_mut(|read| !std::mem::take(read).is_empty())
}

fn read(text: &str) -> Arc<Vec<Part>> {
    use std::hash::{Hash as _, Hasher as _};
    let mut hash = std::collections::hash_map::DefaultHasher::new();
    text.hash(&mut hash);
    READ.with_borrow_mut(|read| {
        // (More than ever stand in a window.)
        if read.len() > 200 {
            read.clear();
        }
        let made = read.entry(hash.finish());
        made.or_insert_with(|| Arc::new(parts(text))).clone()
    })
}

fn part(node: &Node, parts: &mut Vec<Part>) {
    if parts.len() >= MOST_PARTS {
        return;
    }
    let children = || node.children().into_iter().flatten();
    match node {
        Node::Heading(heading) => {
            let mut links = vec![];
            let words = said(node, &mut links);
            parts.push(Part::Heading(heading.depth.into(), words));
            parts.extend(links);
        }
        Node::Code(code) => parts.push(Part::Words(bounded(&format!("Code: {}", code.value)))),
        Node::Math(math) => parts.push(Part::Words(bounded(&math.value))),
        Node::List(list) => {
            for (at, item) in children().enumerate() {
                let from = parts.len();
                (item.children().into_iter().flatten()).for_each(|node| part(node, parts));
                // (Its bullet, or its number.)
                if let Some(Part::Words(words)) = parts.get_mut(from) {
                    let mark = match (list.start, item) {
                        (Some(start), _) => format!("{}. ", start as usize + at),
                        (_, Node::ListItem(item)) if item.checked == Some(true) => "Done: ".into(),
                        (_, Node::ListItem(item)) if item.checked == Some(false) => {
                            "To do: ".into()
                        }
                        _ => "\u{2022} ".into(),
                    };
                    words.insert_str(0, &mark);
                }
            }
        }
        Node::Table(_) => {
            for row in children() {
                let mut links = vec![];
                let cells = row.children().into_iter().flatten();
                let cells: Vec<_> = cells.map(|cell| said(cell, &mut links)).collect();
                parts.push(Part::Words(bounded(&cells.join(", "))));
                parts.extend(links);
            }
        }
        Node::Blockquote(_) | Node::ListItem(_) => children().for_each(|node| part(node, parts)),
        Node::ThematicBreak(_) | Node::Definition(_) => {}
        _ => {
            let mut links = vec![];
            let words = said(node, &mut links);
            if !words.trim().is_empty() {
                parts.push(Part::Words(words));
            }
            parts.extend(links);
        }
    }
}

fn bounded(text: &str) -> String {
    crate::command_text::words(text)
        .chars()
        .take(MOST_LETTERS)
        .collect()
}

/// The words in a node, and the links among them.
fn said(node: &Node, links: &mut Vec<Part>) -> String {
    let mut words = String::new();
    speak(node, &mut words, links);
    bounded(&words)
}

fn speak(node: &Node, words: &mut String, links: &mut Vec<Part>) {
    match node {
        Node::Text(text) => words.push_str(&text.value),
        Node::InlineCode(code) => words.push_str(&code.value),
        Node::InlineMath(math) => words.push_str(&math.value),
        Node::Html(html) => words.push_str(&html.value),
        Node::Image(image) => words.push_str(&image.alt),
        Node::Break(_) => words.push('\n'),
        _ => {
            let from = words.len();
            for child in node.children().into_iter().flatten() {
                speak(child, words, links);
            }
            if let Node::Link(link) = node {
                let name = bounded(words[from..].trim());
                let name = match name.is_empty() {
                    true => bounded(&link.url),
                    false => name,
                };
                links.push(Part::Link(name, link.url.clone()));
            }
        }
    }
}

/// What a press on a link does.
pub(crate) type Opens = Arc<dyn Fn(&str, &mut Window, &mut App) + Send + Sync>;

/// The words of a message, over what is drawn of it: nothing of them is seen, and no press lands on them. It goes into a `relative` element,
/// before what is drawn there. `who` stands before the first of them.
pub(crate) fn words(
    id: impl Into<SharedString>,
    who: Option<&str>,
    text: &str,
    opens: Opens,
) -> Option<AnyElement> {
    if !ON.get() {
        return None;
    }
    let id: SharedString = id.into();
    let mut all = read(text).as_ref().clone();
    if let Some(who) = who {
        match all.first_mut() {
            Some(Part::Words(words) | Part::Heading(_, words)) => {
                words.insert_str(0, &format!("{who}: "))
            }
            _ => all.insert(0, Part::Words(who.to_owned())),
        }
    }
    let whole = || div().absolute().top_0().left_0().size_full();
    let each = all.into_iter().enumerate().map(|(at, part)| {
        let one = whole().id(ElementId::NamedInteger(id.clone(), at as u64));
        match part {
            Part::Heading(level, words) => one.heads(words, level),
            Part::Words(words) => one.reads(words),
            Part::Link(name, url) => {
                let opens = opens.clone();
                (one.role(Role::Link).aria_label(name))
                    .on_a11y_action(Action::Click, move |_, window, cx| opens(&url, window, cx))
            }
        }
    });
    Some(whole().children(each).into_any_element())
}

/// Said by the reader when `words` change, wherever its cursor is: `now` interrupts what it says, for what the person has to answer.
/// Nothing of it is seen.
pub(crate) fn tells(
    id: impl Into<ElementId>,
    words: impl Into<SharedString>,
    now: bool,
) -> Stateful<Div> {
    let live = match now {
        true => Live::Assertive,
        false => Live::Polite,
    };
    (div().absolute().size_0().id(id))
        .role(match now {
            true => Role::Alert,
            false => Role::Status,
        })
        .aria_value(words)
        .a11y_synthetic_children(move |node| node.parent_node().set_live(live))
}

thread_local! {
    static NOTED: std::cell::RefCell<SharedString> = Default::default();
}

/// A view that is drawn again only when something in it changed. For a reader it is drawn each time: what GPUI takes from the last picture is
/// missing in what it tells.
pub(crate) fn kept(view: gpui_kit::AnyView, window: &Window) -> AnyElement {
    match is_on(window) {
        true => view.into_any_element(),
        false => (view.cached(gpui_kit::StyleRefinement::default().size_full())).into_any_element(),
    }
}

/// What a notice in the corner says: gpui-kit's own tell a reader nothing.
pub(crate) fn notes(words: impl Into<SharedString>) {
    if !ON.get() {
        return;
    }
    let words: SharedString = words.into();
    NOTED.with_borrow_mut(|noted| {
        // (The same again is said again: only a change is heard.)
        *noted = match *noted == words {
            true => format!("{words} ").into(),
            false => words,
        }
    });
}

/// It tells them, in the window that is in front.
pub(crate) fn noted(window: &Window) -> Option<Stateful<Div>> {
    if !is_on(window) {
        return None;
    }
    let words = match window.is_window_active() {
        true => NOTED.with_borrow(SharedString::clone),
        false => "".into(),
    };
    Some(tells("noted", words, false))
}

/// What waits for the person in this chat.
pub(crate) fn asks(model: &loft_client::model::ThreadModel) -> SharedString {
    let Some(request) = crate::ask::first_open(model) else {
        return "".into();
    };
    let name = crate::workspace::harness_name(&model.thread.harness);
    if crate::ask::is_form(request) {
        let what = match request.kind {
            loft_protocol::RequestKind::Plan => format!("{name} made a plan"),
            loft_protocol::RequestKind::Secret => format!("{name} asks for a secret"),
            _ => {
                let questions = request.questions();
                let first = questions.first().map_or(&request.title, |it| &it.question);
                let first = crate::command_text::words(first);
                format!(
                    "{name} asks: {}",
                    first.chars().take(SAID).collect::<String>()
                )
            }
        };
        return what.into();
    }
    let asked = crate::items::asked_lines(request, &model.thread.cwd, name);
    let body = asked.body.map(|body| body.chars().take(SAID).collect());
    let all: Vec<String> = [Some(asked.headline), asked.title, body]
        .into_iter()
        .flatten()
        .collect();
    all.join(". ").into()
}

/// Before and after a long chat, for a reader: only the rows in sight are there. They take no room and aren't seen.
pub(crate) fn further(
    scroller: &gpui_kit::Entity<gpui_kit::component::message_scroller::MessageScrollerState>,
    window: &Window,
    cx: &App,
) -> [Option<AnyElement>; 2] {
    /// So many rows at once.
    const ROWS: usize = 6;
    if !is_on(window) {
        return [None, None];
    }
    let state = scroller.read(cx);
    let (top, count) = (state.logical_scroll_top().item_ix, state.item_count());
    let button = |id: &'static str, name: &'static str, to: usize| {
        let scroller = scroller.clone();
        // (VoiceOver passes over what has no size.)
        (div().id(id).absolute().w_full().h(px(1.)))
            .role(Role::Button)
            .aria_label(name)
            .on_a11y_action(Action::Click, move |_, _, cx| {
                scroller.update(cx, |state, cx| state.scroll_to_item(to, cx));
            })
            .into_any_element()
    };
    let earlier = (top > 0).then(|| {
        let to = top.saturating_sub(ROWS);
        button("earlier messages", "Earlier messages", to)
    });
    let later = (!state.is_following_tail() && top + 1 < count).then(|| {
        let to = (top + ROWS).min(count - 1);
        button("later messages", "Later messages", to)
    });
    [earlier, later]
}

/// When the chat that is shown has something new to say: once an agent is done, not while it writes.
#[derive(Default)]
pub(crate) struct News {
    chat: Option<loft_protocol::ThreadId>,
    /// The turn that is going on.
    goes_on: Option<loft_protocol::TurnId>,
    says: SharedString,
    /// The other chats that waited for the person when it was looked last.
    waiting: Option<std::collections::HashSet<loft_protocol::ThreadId>>,
    needs: SharedString,
}

/// So much of an answer is said by itself. All of it can be read in the chat.
const SAID: usize = 400;

impl News {
    /// What there is to say now of this chat.
    pub(crate) fn of(&mut self, model: &loft_client::model::ThreadModel) -> SharedString {
        let goes_on = model.running_turn().map(|turn| turn.id.clone());
        // What was there before the chat was opened isn't news.
        if self.chat.as_ref() != Some(&model.thread.id) {
            (self.chat, self.says) = (Some(model.thread.id.clone()), "".into());
        } else if goes_on.is_some() {
            self.says = "".into();
        } else if let Some(turn) = self.goes_on.take()
            && let Some(turn) = model.turns.iter().find(|it| it.id == turn)
        {
            self.says = is_done(model, turn);
        }
        self.goes_on = goes_on;
        self.says.clone()
    }

    /// Which other chat has come to need the person, of `waiting` with their titles. Those that did when the window opened aren't news.
    pub(crate) fn elsewhere(
        &mut self,
        waiting: Vec<(loft_protocol::ThreadId, String)>,
    ) -> SharedString {
        if let Some(before) = &self.waiting {
            let came: Vec<&str> = (waiting.iter())
                .filter(|(id, _)| !before.contains(id))
                .map(|(_, title)| title.as_str())
                .collect();
            match came[..] {
                [] if waiting.is_empty() => self.needs = "".into(),
                [] => {}
                [title] => self.needs = format!("{title} needs you").into(),
                _ => self.needs = format!("{} chats need you", came.len()).into(),
            }
        }
        self.waiting = Some(waiting.into_iter().map(|(id, _)| id).collect());
        self.needs.clone()
    }
}

/// What the agent said last in a turn.
fn last_words(
    model: &loft_client::model::ThreadModel,
    turn: &loft_protocol::Turn,
) -> Option<String> {
    let items = model.items.iter().rev();
    let mut items =
        items.filter(|it| it.turn_id.as_ref() == Some(&turn.id) && it.parent_id.is_none());
    items.find_map(|it| match &it.body {
        loft_protocol::ItemBody::AssistantMessage { text } if !text.trim().is_empty() => {
            Some(text.clone())
        }
        _ => None,
    })
}

fn is_done(model: &loft_client::model::ThreadModel, turn: &loft_protocol::Turn) -> SharedString {
    use loft_protocol::TurnStatus;
    let name = crate::workspace::harness_name(&model.thread.harness);
    match turn.status {
        TurnStatus::Interrupted => format!("{name} stopped").into(),
        TurnStatus::Failed => format!("{name} failed").into(),
        _ => match last_words(model, turn) {
            Some(reply) => {
                let words = parts(&reply).into_iter().filter_map(|part| match part {
                    Part::Heading(_, words) | Part::Words(words) => Some(words),
                    Part::Link(..) => None,
                });
                let words = words.collect::<Vec<_>>().join("\n");
                let is_cut = words.chars().count() > SAID;
                let said: String = words.chars().take(SAID).collect();
                let more = if is_cut { "\u{2026}" } else { "" };
                format!("{name}: {said}{more}").into()
            }
            None => format!("{name} is done").into(),
        },
    }
}
