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

pub(crate) mod press;

use gpui_kit::accesskit::{Action, Live};
use gpui_kit::{
    AnyElement, App, Div, ElementId, InteractiveElement as _, IntoElement as _, ParentElement as _,
    Role, SharedString, Stateful, StatefulInteractiveElement as _, Styled as _, Window, div, px,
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
    KEYS.set(window.last_input_was_keyboard());
    press::next_frame(window);
}

thread_local! {
    static KEYS: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// For a control that shows only while the pointer is on its `group`. A reader has no pointer, and what isn't drawn isn't there for it: while
/// one is on, the control is drawn so that nobody sees it, or seen while the person goes by keys. (Any program that asks the computer what
/// is in the window counts as a reader, a window arranger too: the window looks the same with it.)
pub(crate) fn under_pointer<E: gpui_kit::Styled + gpui_kit::InteractiveElement>(
    control: E,
    group: impl Into<SharedString>,
) -> E {
    match (ON.get(), KEYS.get()) {
        (true, true) => control,
        (true, false) => (control.opacity(0.)).group_hover(group, |d| d.opacity(1.)),
        (false, _) => control.invisible().group_hover(group, |d| d.visible()),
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
    /// One of a few of which this one is on, or isn't. (A Mac's reader hears `aria_selected` only of rows and tabs.)
    fn picked(self, is_picked: bool) -> Self;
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
        let name = name.into();
        // (Any button: a right-click's menu gives the keyboard back to what had it.)
        press::reaches(self, &name)
            .role(Role::Button)
            .aria_label(name)
            .on_any_mouse_down(|_, window, _| window.prevent_default())
    }

    fn unfolds(self, name: impl Into<SharedString>, is_open: bool) -> Self {
        let state = if is_open { "expanded" } else { "collapsed" };
        // (A Mac's reader is told of it only as a value.)
        self.says(name).aria_expanded(is_open).aria_value(state)
    }

    fn picked(self, is_picked: bool) -> Self {
        let state = if is_picked { "selected" } else { "" };
        self.aria_selected(is_picked).aria_value(state)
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

/// The same beside others in their place, `at` which.
pub(crate) fn line(at: impl Into<ElementId>, words: impl Into<SharedString>) -> Stateful<Div> {
    let words = words.into();
    div().id(at).reads(words.clone()).child(words)
}

/// What an agent wrote and any amount of it, for [`Says::reads`]. Nothing while no reader is on.
pub(crate) fn long(words: &str) -> SharedString {
    match ON.get() {
        true => bounded(words).into(),
        false => "".into(),
    }
}

/// So much of a text is told. An agent can write any amount.
const MOST_PARTS: usize = 400;
const MOST_LETTERS: usize = 20_000;
const MOST_IN_ALL: usize = 100_000;
/// What stands where the rest would.
const NOT_ALL: &str = "There is more here than is read out.";

/// Markdown without its marks, a paragraph at a time. A link comes right after the words it stands in.
pub(crate) fn parts(text: &str) -> Vec<Part> {
    // One that is slow to read as Markdown, or too deep, is told as it is written.
    if !crate::named::is_soon_read(text) || crate::media::is_too_much(text) {
        let written = text.split("\n\n").filter(|words| !words.trim().is_empty());
        let parts = written.take(MOST_PARTS + 1);
        return cut(parts.map(|words| Part::Words(bounded(words))).collect());
    }
    let options = markdown::ParseOptions::gfm();
    let mut parts = Vec::new();
    match markdown::to_mdast(text, &options) {
        Ok(Node::Root(root)) => root.children.iter().for_each(|node| part(node, &mut parts)),
        _ => parts.push(Part::Words(bounded(text))),
    }
    cut(parts)
}

/// Not more than a window can hold, and it says so where that isn't all: what is left out may be what matters.
fn cut(mut parts: Vec<Part>) -> Vec<Part> {
    let mut letters = 0;
    let fits = parts.iter().take_while(|part| {
        letters += match part {
            Part::Heading(_, words) | Part::Words(words) => words.len(),
            Part::Link(name, url) => name.len() + url.len(),
        };
        letters <= MOST_IN_ALL
    });
    // (One part alone is told, however long: it was cut by itself.)
    let most = fits.count().clamp(1, MOST_PARTS);
    if parts.len() > most {
        parts.truncate(most);
        parts.push(Part::Words(NOT_ALL.into()));
    }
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
    if parts.len() > MOST_PARTS {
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
    // (Of a very long one only so much is looked at: four bytes are the most for one letter.)
    let most = text.floor_char_boundary(MOST_LETTERS * 4);
    let words = crate::command_text::words(&text[..most]);
    match words.char_indices().nth(MOST_LETTERS) {
        Some((at, _)) => format!("{}\u{2026} {NOT_ALL}", &words[..at]),
        None if most < text.len() => format!("{words}\u{2026} {NOT_ALL}"),
        None => words,
    }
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
        // What an agent writes doesn't pass for the person's words, or for ours.
        for part in all.iter_mut().skip(1) {
            if let Part::Words(words) = part
                && ["You:", "Error:"]
                    .iter()
                    .any(|start| words.starts_with(start))
            {
                words.insert_str(0, &format!("{who}: "));
            }
        }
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

#[derive(Default)]
struct Noted {
    words: SharedString,
    /// The window that tells them: the first one in front after they came.
    by: Option<gpui_kit::WindowId>,
}

thread_local! {
    static NOTED: std::cell::RefCell<Noted> = Default::default();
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
        let words = match noted.words == words {
            true => format!("{words} ").into(),
            false => words,
        };
        *noted = Noted { words, by: None };
    });
}

/// It tells them, in the window that is in front, and not again when that one comes back to the front.
pub(crate) fn noted(window: &Window) -> Option<Stateful<Div>> {
    is_on(window).then(|| {
        let words = NOTED.with_borrow_mut(|noted| {
            noted.is_told(
                window.window_handle().window_id(),
                window.is_window_active(),
            )
        });
        tells("noted", words, false).child(press::sees_the_pointer())
    })
}

impl Noted {
    fn is_told(&mut self, by: gpui_kit::WindowId, is_in_front: bool) -> SharedString {
        match (self.by, is_in_front) {
            (None, true) => self.by = Some(by),
            (Some(told), false) if told == by => *self = Self::default(),
            _ => {}
        }
        match self.by == Some(by) {
            true => self.words.clone(),
            false => "".into(),
        }
    }
}

/// The beginning of what an agent asks for, to be said by itself. It says so where that isn't all.
fn first_words(all: &str) -> String {
    match all.chars().count() > SAID {
        true => {
            let first: String = all.chars().take(SAID).collect();
            format!("{first}\u{2026} That is not all: the rest is on the card")
        }
        false => all.to_owned(),
    }
}

/// What waits for the person in this chat, and which request that is.
fn asks(model: &loft_client::model::ThreadModel) -> Option<(SharedString, SharedString)> {
    let request = crate::ask::first_open(model)?;
    let id = SharedString::from(format!("asks {}", request.id.as_str()));
    let name = crate::workspace::harness_name(&model.thread.harness);
    let change = request.change();
    if crate::ask::is_form(request) || change.is_some() {
        let what = match request.kind {
            _ if let Some(change) = &change => {
                let asked = first_words(&crate::command_text::words(&change.question()));
                format!("{name} asks: {asked}")
            }
            loft_protocol::RequestKind::Plan => format!("{name} made a plan"),
            loft_protocol::RequestKind::Secret => format!("{name} asks for a secret"),
            _ => {
                let questions = request.questions();
                let first = questions.first().map_or(&request.title, |it| &it.question);
                let first = first_words(&crate::command_text::words(first));
                format!("{name} asks: {first}")
            }
        };
        return Some((id, what.into()));
    }
    let asked = crate::items::asked_lines(request, &model.thread.cwd, name);
    let body = asked.body.map(|body| first_words(&body));
    let all: Vec<String> = [Some(asked.headline), asked.title, body]
        .into_iter()
        .flatten()
        .collect();
    Some((id, all.join(". ").into()))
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
    /// The chats that waited for the person when it was looked last.
    waiting: Option<std::collections::HashSet<loft_protocol::ThreadId>>,
    /// Those of them that are told, and how.
    needs: (Vec<loft_protocol::ThreadId>, SharedString),
}

/// So much of an answer is said by itself. All of it can be read in the chat.
const SAID: usize = 400;

impl News {
    /// All that is told by itself now. It stands at the window's root, always the same elements: one that comes anew is said, though it says
    /// nothing new. Each request has one of its own, so the next is said also when it asks for the same.
    pub(crate) fn told(
        &mut self,
        open: Option<&loft_protocol::ThreadId>,
        model: Option<&loft_client::model::ThreadModel>,
        waiting: Vec<(loft_protocol::ThreadId, String)>,
    ) -> impl gpui_kit::IntoElement + use<> {
        let news = model.map_or_else(SharedString::default, |model| self.of(model));
        let asks = model.and_then(asks);
        let elsewhere = self.elsewhere(waiting, open);
        // (What this chat asks comes first. The other is said after it.)
        let elsewhere = if asks.is_some() { "".into() } else { elsewhere };
        (div().absolute().size_0())
            .child(tells("news", news, false))
            .children(asks.map(|(id, words)| tells(id, words, true)))
            .child(tells("asks elsewhere", elsewhere, false))
    }

    /// What there is to say now of this chat.
    fn of(&mut self, model: &loft_client::model::ThreadModel) -> SharedString {
        let goes_on = model.running_turn().map(|turn| turn.id.clone());
        // What was there before the chat was opened isn't news.
        if self.chat.as_ref() != Some(&model.thread.id) {
            (self.chat, self.says) = (Some(model.thread.id.clone()), "".into());
        } else if goes_on.is_some() && self.goes_on == goes_on {
            self.says = "".into();
        } else if let Some(turn) = self.goes_on.take()
            && let Some(turn) = model.turns.iter().find(|it| it.id == turn)
        {
            // (Also when what waited in the queue has begun by now.)
            self.says = is_done(model, turn);
        } else if goes_on.is_some() {
            self.says = "".into();
        }
        self.goes_on = goes_on;
        self.says.clone()
    }

    /// Which chat has come to need the person, of `waiting` with their titles, besides the open one. Those that did when the window opened
    /// aren't news.
    fn elsewhere(
        &mut self,
        waiting: Vec<(loft_protocol::ThreadId, String)>,
        open: Option<&loft_protocol::ThreadId>,
    ) -> SharedString {
        let ids: std::collections::HashSet<_> = waiting.iter().map(|(id, _)| id.clone()).collect();
        // It is over once one of them is looked at, or answered elsewhere.
        if (self.needs.0.iter()).any(|id| Some(id) == open || !ids.contains(id)) {
            self.needs = Default::default();
        }
        if let Some(before) = &self.waiting {
            let came = waiting.iter();
            let came = came.filter(|(id, _)| !before.contains(id) && Some(id) != open);
            let came: Vec<_> = came.collect();
            let words = match came[..] {
                [] => None,
                // (Ours first: the title is somebody's words.)
                [(_, title)] => {
                    let title = crate::command_text::words_on_a_line(title, 60);
                    Some(format!("Another chat needs you: {title}"))
                }
                _ => Some(format!("{} other chats need you", came.len())),
            };
            if let Some(words) = words {
                let ids = came.iter().map(|(id, _)| id.clone()).collect();
                self.needs = (ids, words.into());
            }
        }
        self.waiting = Some(ids);
        self.needs.1.clone()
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
