// Changed for Aere Agents: new here.
//! What goes between a coordinator and its threads: in the coordinator's chat a quiet line for each kind of it, which threads that come one
//! after the other share. In a thread's own chat what other agents wrote to it isn't drawn: its agent got it, the person sees the answer.
//! Titles, reports and questions are an agent's words: shown as such, never followed.

use super::cards::{TITLE_CHARACTERS, one_line, thread_in};
use super::note_flight::{self, FlightKind};
use crate::ink;
use crate::items::{reply_text_view, user_markdown};
use crate::reader::Says as _;
use crate::store::{AppStore, StoreEvent, ThreadState, folded_words, is_noise};
use crate::theme::Palette;
#[cfg(test)]
use aere_inbox::Piece;
use aere_inbox::{AwayLine, AwayPart, Standing};
use aere_wire::CardKind;
use gpui_kit::assets::IconName;
use gpui_kit::component::{Icon, Sizable as _, h_flex, v_flex};
use gpui_kit::{
    Animation, AnimationExt as _, AnyElement, App, Div, Entity, FontWeight,
    InteractiveElement as _, IntoElement, ParentElement as _, SharedString,
    StatefulInteractiveElement as _, Styled as _, Window, div, prelude::FluentBuilder as _, px,
    relative,
};
use loft_client::model::ThreadModel;
use loft_protocol::{
    Folding, Item, ItemBody, ItemId, MessageFrom, StartedBy, ThreadId, ThreadRole, TurnId,
};
use serde::Deserialize as _;
use std::collections::HashMap;
use std::time::Duration;

/// An agent's words on a line, and those under the pointer.
const WORDS: usize = 200;
const WORDS_IN_TIP: usize = 300;
/// The words begin here: before them are the pen's hook and the note.
const WORDS_AT: f32 = 46.;
const LINE_HEIGHT: f32 = 24.;
/// More threads aren't named on a line.
const MOST_ON_A_LINE: usize = 12;
/// Before what the coordinator did about it.
const STEPS_AT: f32 = 5.;
/// A new line comes in.
const COMES_IN: Duration = Duration::from_millis(250);
const IS_NEW_MS: i64 = 1_500;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Started,
    Asked,
    Forwarded,
    Reported,
    Ended,
    /// A thread wrote to the coordinator.
    Wrote,
    /// The engine told the coordinator of threads.
    CaughtUp,
    /// In a thread's own chat: it told the coordinator.
    Told,
}

impl Kind {
    fn is_outgoing(self) -> bool {
        matches!(
            self,
            Self::Started | Self::Asked | Self::Forwarded | Self::Told
        )
    }
}

/// What an item says that is drawn as (a part of) such a line. Looked at with every change of a chat: nothing is copied.
struct Note<'a> {
    kind: Kind,
    /// Of one that ended.
    how: &'a str,
    /// The thread's id, or what it goes by.
    thread: &'a str,
    /// "t3 · Fix the CSS".
    name: &'a str,
    number: Option<u32>,
}

/// "t3 · Fix the CSS" as it stands on the cards: 3, and the title.
fn read_name(name: &str) -> (Option<u32>, &str) {
    let (first, title) = name.split_once(" \u{b7} ").unwrap_or((name, ""));
    let number = first.strip_prefix('t').and_then(|n| n.parse().ok());
    match number {
        Some(number) => (Some(number), title),
        None => (None, name),
    }
}

/// The threads that the engine's message to the coordinator names: "- t3 (Claude Code) …".
fn named_in(message: &str) -> Vec<u32> {
    let mut all = Vec::new();
    for line in message.lines() {
        let label = line.strip_prefix("- t").and_then(|l| l.split(' ').next());
        if let Some(number) = label.and_then(|n| n.parse().ok())
            && !all.contains(&number)
        {
            all.push(number);
        }
    }
    all
}

/// "Reading what t2 found": the coordinator's turn is about news of its threads, and it has written nothing about it yet.
pub(crate) fn reading(items: &[Item], turn: &TurnId) -> Option<String> {
    let is_its = |item: &&Item| item.turn_id.as_ref().is_none_or(|of| of == turn);
    let count = items.iter().rev().take_while(is_its).count();
    let its = &items[items.len() - count..];
    let mut its = its.iter().filter(|item| item.turn_id.is_some());
    let begins = its.find(|item| matches!(item.body, ItemBody::UserMessage { .. }))?;
    let ItemBody::UserMessage {
        text,
        from: Some(MessageFrom::Updates { .. }),
        ..
    } = &begins.body
    else {
        return None;
    };
    let mut folding = Folding::default();
    folding.takes(begins);
    for item in its {
        // (An answer that is folded away doesn't show: it still reads. A message that came meanwhile only ends the folding.)
        let is_folded = folding.takes(item);
        let has_words =
            matches!(&item.body, ItemBody::AssistantMessage { text } if !text.trim().is_empty());
        if has_words && item.parent_id.is_none() && !is_folded {
            return None;
        }
    }
    match named_in(text)[..] {
        [] => None,
        [one] => Some(format!("Reading what t{one} found")),
        [one, two] => Some(format!("Reading what t{one} and t{two} found")),
        ref all => Some(format!("Reading what {} threads found", all.len())),
    }
}

impl<'a> Note<'a> {
    fn of(item: &'a Item) -> Option<Self> {
        let plain = |kind| Self {
            kind,
            how: "",
            thread: "",
            name: "",
            number: None,
        };
        let card = match &item.body {
            ItemBody::UserMessage {
                attachments, from, ..
            } if attachments.is_empty() => {
                return match from {
                    Some(MessageFrom::Thread { number }) => Some(Self {
                        number: Some(*number),
                        ..plain(Kind::Wrote)
                    }),
                    Some(MessageFrom::Updates { .. }) => Some(plain(Kind::CaughtUp)),
                    _ => None,
                };
            }
            // (One about a deleted thread is empty.)
            ItemBody::Card { card, words } if !words.is_empty() => card,
            _ => return None,
        };
        let (kind, about) = card["kind"].as_object()?.iter().next()?;
        let (kind, name) = match kind.as_str() {
            "threadStarted" => (Kind::Started, "label"),
            "asked" => (Kind::Asked, "name"),
            "forwarded" => (Kind::Forwarded, "name"),
            "report" => (Kind::Reported, "from"),
            "ended" => (Kind::Ended, "from"),
            "reportedBack" => return Some(plain(Kind::Told)),
            _ => return None,
        };
        let says = |what: &str| about[what].as_str().unwrap_or_default();
        let name = says(name);
        // One that names nobody has only its words.
        let thread = Some(says("thread")).filter(|id| !id.is_empty())?;
        Some(Self {
            kind,
            how: says("how"),
            thread,
            name,
            number: read_name(name).0,
        })
    }

    fn shares_a_line_with(&self, other: &Self) -> bool {
        // Whatever one wrote has a line of its own: its words stand nowhere else.
        self.kind == other.kind && self.how == other.how && self.kind != Kind::Wrote
    }
}

/// Which items of a chat are drawn as one line.
#[derive(Debug, Default, PartialEq)]
pub(crate) struct Lines {
    /// The first item of a line, and the items it says something of: the last of each thread.
    lines: HashMap<usize, Vec<usize>>,
    /// Not drawn, and where they show instead.
    hidden: HashMap<usize, Option<usize>>,
    /// The first item of a line, and the news whose answer is folded into that line.
    folds: HashMap<usize, usize>,
    /// The first message, if another agent wrote it.
    starts: Option<usize>,
}

impl Lines {
    /// How many handoff notes these lines hold (each line's latest word per thread).
    pub(crate) fn handoffs(&self) -> usize {
        self.lines.values().map(Vec::len).sum()
    }

    pub fn of(model: &ThreadModel) -> Self {
        let items = &model.items;
        if model.thread.is_coordinator() {
            Self::passed(items)
        } else {
            Self::in_a_thread(items, model.older)
        }
    }

    /// `is_cut`: earlier messages aren't here.
    fn in_a_thread(items: &[Item], is_cut: bool) -> Self {
        let mut all = Self::default();
        let mut is_first = !is_cut;
        for (ix, item) in items.iter().enumerate() {
            match &item.body {
                ItemBody::UserMessage {
                    from: Some(MessageFrom::Coordinator | MessageFrom::Thread { .. }),
                    attachments,
                    ..
                } if attachments.is_empty() => {
                    if std::mem::take(&mut is_first) {
                        all.starts = Some(ix);
                    } else {
                        all.hidden.insert(ix, None);
                    }
                }
                ItemBody::UserMessage { .. } => is_first = false,
                ItemBody::Card { .. }
                    if Note::of(item).is_some_and(|note| note.kind == Kind::Told) =>
                {
                    all.lines.insert(ix, vec![ix]);
                }
                _ => {}
            }
        }
        all
    }

    /// Notes one after the other (the agent's steps, and answers that are folded, may stand between) that say the same share a line.
    fn passed(items: &[Item]) -> Self {
        let mut all = Self::default();
        let mut folding = Folding::default();
        // The lines right above, and the first of them that came in.
        let (mut run, mut first): (Vec<(usize, Note)>, Option<usize>) = (Vec::new(), None);
        for (ix, item) in items.iter().enumerate() {
            let is_folded = folding.takes(item);
            if is_folded || item.parent_id.is_some() || is_noise(item) || is_step(item) {
                continue;
            }
            let Some(note) = Note::of(item) else {
                // (One about a deleted thread.)
                if !matches!(&item.body, ItemBody::Card { words, .. } if words.is_empty()) {
                    (run, first) = (Vec::new(), None);
                }
                continue;
            };
            let is_outgoing = note.kind.is_outgoing();
            if (run.first()).is_some_and(|(_, above)| above.kind.is_outgoing() != is_outgoing) {
                (run, first) = (Vec::new(), None);
            }
            if note.kind == Kind::CaughtUp {
                let ItemBody::UserMessage { text, .. } = &item.body else {
                    continue;
                };
                let numbers = |line: &usize| {
                    let ixs = all.lines[line].iter();
                    ixs.filter_map(|ix| Note::of(&items[*ix])?.number)
                };
                let above: Vec<u32> = run.iter().flat_map(|(line, _)| numbers(line)).collect();
                let is_said = !run.is_empty() && named_in(text).iter().all(|n| above.contains(n));
                let line = match first.filter(|_| is_said) {
                    Some(line) => {
                        all.hidden.insert(ix, Some(line));
                        line
                    }
                    None => {
                        all.lines.insert(ix, vec![ix]);
                        ix
                    }
                };
                if folding.is_on() {
                    all.folds.insert(line, ix);
                }
                // What comes next is about something else.
                (run, first) = (Vec::new(), None);
                continue;
            }
            let is_same =
                |at: &usize| Note::of(&items[*at]).is_some_and(|one| one.thread == note.thread);
            let shared = (run.iter().rev()).find(|(_, above)| note.shares_a_line_with(above));
            // Asked twice: two lines, so that neither question is missing.
            let shared = shared
                .map(|(line, _)| *line)
                .filter(|line| note.kind != Kind::Asked || !all.lines[line].iter().any(is_same));
            match shared {
                Some(line) => {
                    all.hidden.insert(ix, Some(line));
                    let says = all.lines.get_mut(&line).expect("a line of this run");
                    match says.iter().position(is_same) {
                        Some(at) => says[at] = ix,
                        None => says.push(ix),
                    }
                }
                None => {
                    all.lines.insert(ix, vec![ix]);
                    if !is_outgoing && first.is_none() {
                        first = Some(ix);
                    }
                    run.push((ix, note));
                }
            }
        }
        all
    }

    pub fn is_hidden(&self, ix: usize) -> bool {
        self.hidden.contains_key(&ix)
    }

    /// Where an item shows that isn't drawn by itself.
    pub fn shows_at(&self, ix: usize) -> Option<usize> {
        *self.hidden.get(&ix)?
    }

    pub fn lines(&self) -> impl Iterator<Item = usize> + '_ {
        self.lines.keys().copied().chain(self.starts)
    }

    pub fn is_line(&self, ix: usize) -> bool {
        self.lines.contains_key(&ix) || self.starts == Some(ix)
    }
}

/// The agent's work around a note.
fn is_step(item: &Item) -> bool {
    match &item.body {
        ItemBody::Reasoning { .. } => true,
        ItemBody::AssistantMessage { text } => text.trim().is_empty(),
        ItemBody::ToolCall { .. } => !crate::ask::is_record(item) && !crate::view::is_view(item),
        _ => false,
    }
}

/// A thread as a line names it.
struct Named {
    label: Option<String>,
    title: String,
    words: String,
    opens: Option<ThreadId>,
}

impl Named {
    fn title(&self) -> &str {
        match self.title.is_empty() {
            true => self.label.as_deref().unwrap_or("A thread"),
            false => &self.title,
        }
    }

    fn whole(&self) -> String {
        match &self.label {
            Some(label) if !self.title.is_empty() => format!("{label} \u{b7} {}", self.title),
            _ => self.title().to_owned(),
        }
    }
}

struct Line {
    kind: Kind,
    how: String,
    threads: Vec<Named>,
    /// When it told the coordinator.
    at: Option<String>,
}

impl Line {
    fn of(ixs: &[usize], model: &ThreadModel, store: &AppStore) -> Option<Self> {
        let mut line = None;
        for ix in ixs {
            let item = model.items.get(*ix)?;
            let note = Note::of(item)?;
            let line = line.get_or_insert_with(|| Self {
                kind: note.kind,
                how: note.how.to_owned(),
                threads: Vec::new(),
                at: None,
            });
            match &item.body {
                ItemBody::UserMessage { text, .. } => match note.number {
                    Some(number) => line.threads.push(numbered(number, text, model, store)),
                    None => {
                        let all = named_in(text).into_iter();
                        line.threads
                            .extend(all.map(|number| numbered(number, "", model, store)));
                    }
                },
                ItemBody::Card { card, .. } => {
                    // (One that can't be read doesn't take the others along.)
                    let Ok(kind) = CardKind::deserialize(&card["kind"]) else {
                        continue;
                    };
                    let (id, words) = match kind {
                        CardKind::ReportedBack { at } => {
                            line.at = time_of(at);
                            continue;
                        }
                        CardKind::ThreadStarted { thread, title, .. } => {
                            line.threads.push(on_card(
                                thread,
                                note.number,
                                &title,
                                "",
                                item,
                                store,
                            ));
                            continue;
                        }
                        CardKind::Asked { thread, text, .. }
                        | CardKind::Report {
                            thread: Some(thread),
                            text,
                            ..
                        }
                        | CardKind::Ended {
                            thread: Some(thread),
                            text,
                            ..
                        } => (thread, text),
                        CardKind::Forwarded { thread, .. } => (thread, String::new()),
                        _ => return None,
                    };
                    let (number, title) = read_name(note.name);
                    line.threads
                        .push(on_card(id, number, title, &words, item, store));
                }
                _ => return None,
            }
        }
        let names_nobody = |line: &Self| {
            line.threads.is_empty() && !matches!(line.kind, Kind::Told | Kind::CaughtUp)
        };
        line.filter(|line| !names_nobody(line))
    }

    /// What stands before the names, and after them.
    fn around(&self) -> (&'static str, String) {
        let one = match self.threads.as_slice() {
            [one] => crate::text::plain_summary(&one.words, WORDS),
            _ => String::new(),
        };
        let is_one = self.threads.len() == 1;
        let why = |says: String| match one.is_empty() {
            true => says,
            false => format!("{says}: {one}"),
        };
        match self.kind {
            Kind::Started => ("Started ", String::new()),
            // (To the coordinator of another project a question and an answer go the same way.)
            Kind::Asked if self.threads.iter().all(|t| t.label.is_none()) => {
                ("Wrote to ", why(String::new()))
            }
            Kind::Asked => ("Asked ", why(String::new())),
            // The pen's hook says which way it went.
            Kind::Forwarded | Kind::Reported => ("", String::new()),
            Kind::Wrote => ("", why(String::new())),
            Kind::Ended => (
                "",
                match self.how.as_str() {
                    "Plan declined" if is_one => " waits for you: you declined its plan".to_owned(),
                    "Plan declined" => " wait for you: you declined their plans".to_owned(),
                    "Failed" => why(" failed".to_owned()),
                    "Stuck" if is_one => why(" is stuck".to_owned()),
                    "Stuck" => " are stuck".to_owned(),
                    how => format!(" {} without a report", one_line(how, 80).to_lowercase()),
                },
            ),
            Kind::CaughtUp if self.threads.is_empty() => {
                ("Caught up on its threads", String::new())
            }
            Kind::CaughtUp => ("Caught up on ", String::new()),
            Kind::Told => {
                let at = self.at.iter().map(|at| format!(" \u{b7} {at}")).collect();
                ("Reported back to the coordinator", at)
            }
        }
    }

    /// All of it, for a reader: there is no hook to see.
    fn says(&self) -> String {
        let (before, after) = self.around();
        let names = self.threads.iter().map(Named::whole);
        let mut words = before.to_owned();
        if self.kind == Kind::Forwarded {
            words.push_str("Forwarded your message to ");
        }
        for (at, name) in names.take(MOST_ON_A_LINE).enumerate() {
            words.push_str(joint(at, self.threads.len()));
            words.push_str(&name);
        }
        if let more @ 1.. = self.threads.len().saturating_sub(MOST_ON_A_LINE) {
            words.push_str(&format!(" and {more} more"));
        }
        words.push_str(&after);
        if self.kind == Kind::Reported {
            words.push_str(" reported back");
        }
        words
    }
}

fn joint(at: usize, count: usize) -> &'static str {
    match at {
        0 => "",
        _ if at == count - 1 => " and ",
        _ => ", ",
    }
}

fn numbered(number: u32, words: &str, model: &ThreadModel, store: &AppStore) -> Named {
    let chat = &model.thread;
    let here = store
        .workspace
        .threads
        .iter()
        .find(|thread| thread.project_id == chat.project_id && thread.number() == Some(number));
    let opens = match here {
        Some(thread) => Some(thread.id.clone()),
        None => store.numbered_there(&chat.id, number),
    };
    let title = opens.as_ref().and_then(|id| store.known(id));
    Named {
        label: Some(format!("t{number}")),
        title: title.map_or(String::new(), |t| one_line(&t.title, TITLE_CHARACTERS)),
        words: words.to_owned(),
        opens,
    }
}

/// `then`: its title when the card came.
fn on_card(
    thread: aere_wire::Id,
    number: Option<u32>,
    then: &str,
    words: &str,
    item: &Item,
    store: &AppStore,
) -> Named {
    let id = thread_in(&item.thread_id, thread);
    let known = store.known(&id);
    // (To the coordinator of another project a message goes by the project's name.)
    let now = known.as_ref().filter(|now| now.label.is_some());
    let title = now.map_or(then, |now| &now.title);
    let label = now.and_then(|now| now.label.clone());
    Named {
        label: label.or_else(|| number.map(|number| format!("t{number}"))),
        title: one_line(title, TITLE_CHARACTERS),
        words: words.to_owned(),
        opens: Some(id),
    }
}

/// `at`: in seconds since the start of 2001, as on every card.
fn time_of(at: f64) -> Option<String> {
    const START_OF_2001: i64 = 978_307_200;
    const YEAR_9999: f64 = 252_000_000_000.;
    let seconds = (0. ..YEAR_9999).contains(&at).then_some(at as i64)?;
    let at = chrono::DateTime::from_timestamp(seconds + START_OF_2001, 0)?;
    let local = at.with_timezone(&chrono::Local);
    Some(local.format("%-I:%M %p").to_string())
}

/// The line that begins with item `ix`.
#[allow(clippy::too_many_arguments)]
pub(crate) fn render(
    thread: &Entity<ThreadState>,
    store: &Entity<AppStore>,
    state: &ThreadState,
    model: &ThreadModel,
    ix: usize,
    p: &Palette,
    window: &Window,
    cx: &App,
) -> AnyElement {
    let item = &model.items[ix];
    if state.passing.starts == Some(ix) {
        return started(model, item, p);
    }
    let ixs = state.passing.lines.get(&ix);
    let Some(line) = ixs.and_then(|ixs| Line::of(ixs, model, store.read(cx))) else {
        return div().into_any_element();
    };
    let size = crate::ask::sheet::points(13.5);
    let width = |words: &str| {
        let size = f32::from(size.to_pixels(window.rem_size()));
        crate::workspace::text_width(words, size, FontWeight::NORMAL, None, window)
    };
    let (before, after) = line.around();
    let count = line.threads.len();
    // What one wrote unfolds under the line, if the line can't show it all.
    let message = (line.kind == Kind::Wrote).then(|| line.threads[0].words.trim());
    let whole = whole(item);
    let steps = state.passing.folds.get(&ix).map(|news| &model.items[*news]);
    let steps = steps.and_then(|news| folded_words(&model.items, news));
    let beside = steps.map_or(0., |words| STEPS_AT + width(&format!("\u{b7} {words}")));
    let is_open = is_open(state, model, ix);
    let is_cut = |message: &str| {
        let room = f32::from(state.row_width.get().unwrap_or(p.content_width)) - WORDS_AT - beside;
        after != format!(": {message}") || width(line.threads[0].title()) + width(&after) > room
    };
    let unfolds = is_open || message.is_some_and(is_cut);

    let more = count.saturating_sub(MOST_ON_A_LINE);
    let names = line.threads.iter().take(MOST_ON_A_LINE).enumerate();
    let names = names.flat_map(|(at, named)| {
        let joint = Some(joint(at, count)).filter(|joint| !joint.is_empty());
        let joint = joint.map(|joint| spaced(joint).into_any_element());
        let is_asked = line.kind == Kind::Asked;
        let name = name(
            item,
            at,
            named,
            is_asked,
            count > 1,
            !after.is_empty(),
            store,
            p,
        );
        [joint, Some(name.into_any_element())].into_iter().flatten()
    });
    let words = h_flex()
        .id(SharedString::from(format!("news-{}", item.id)))
        .flex_1()
        .min_w_0()
        .h(px(LINE_HEIGHT))
        .items_center()
        .overflow_hidden()
        .children((!before.is_empty()).then(|| spaced(before)))
        .children(names)
        .children((more > 0).then(|| spaced(&format!(" and {more} more"))))
        .children((!after.is_empty()).then(|| {
            let after = match is_open {
                true => ":".to_owned(),
                false => after.clone(),
            };
            let words = div()
                .id(SharedString::from(format!("news-words-{}", item.id)))
                .flex_shrink(1.)
                .min_w_0()
                .truncate();
            #[cfg(all(test, feature = "test-support"))]
            let words = words.debug_selector(|| "news words".into());
            let words = words.child(unbroken(&after));
            match unfolds {
                true => {
                    let (thread, key) = (thread.clone(), whole.clone());
                    words
                        .cursor_pointer()
                        .hover(|d| d.text_color(p.foreground))
                        .unfolds("The whole message", is_open)
                        .on_click(move |_, _, cx| {
                            let key = key.clone();
                            thread.update(cx, |t, cx| t.toggle(key, false, cx));
                        })
                }
                false => words,
            }
        }))
        .children(folded(thread, state, model, ix, p));
    let hook = match line.kind.is_outgoing() {
        true => &aere_ink::HOOK_OUT,
        false => &aere_ink::HOOK_IN,
    };
    let row = h_flex()
        .h(px(LINE_HEIGHT))
        .child(ink::mark(hook, p.muted_foreground.opacity(0.7)))
        .child(
            div()
                .flex_none()
                .w(px(WORDS_AT - hook.width))
                .pl(px(6.))
                .child(ink::mark(&aere_ink::NOTE, p.muted_foreground)),
        )
        .child(words);
    let body = v_flex()
        .id(SharedString::from(format!("note-{}", item.id)))
        .reads(crate::reader::long(&line.says()))
        .text_size(size)
        .text_color(p.muted_foreground)
        .relative()
        .child(measures(state))
        .child(row)
        .when(is_open, |d| {
            d.child(div().pl(px(WORDS_AT)).pb(px(6.)).child(message_of(
                item,
                line.threads.first(),
                state,
                model,
                store,
                cx,
            )))
        });
    #[cfg(all(test, feature = "test-support"))]
    let body = body.debug_selector(|| "news".into());
    let is_new = state.engine_ms(cx) - item.updated_at_ms < IS_NEW_MS;
    if is_new && !cx.reduce_motion() {
        let id = SharedString::from(format!("note-comes-{}", item.id));
        let comes = Animation::new(COMES_IN);
        let body = body.with_animation(id, comes, |d, along| d.opacity(along));
        return match flight_kind(&line.kind) {
            Some(kind) => body.child(flight_overlay(item, kind, p)).into_any_element(),
            None => body.into_any_element(),
        };
    }
    body.into_any_element()
}

/// The notes that fly: handed to a thread, or a report back from one.
fn flight_kind(kind: &Kind) -> Option<FlightKind> {
    match kind {
        Kind::Started | Kind::Asked | Kind::Forwarded => Some(FlightKind::Handoff),
        Kind::Reported | Kind::Ended => Some(FlightKind::Report),
        Kind::Wrote | Kind::CaughtUp | Kind::Told => None,
    }
}

/// A brief paper note with a dotted ink trail. Decorative: it takes no clicks, says nothing to a
/// screen reader (the line itself does), and stops drawing when the animation ends.
fn flight_overlay(item: &Item, kind: FlightKind, p: &Palette) -> AnyElement {
    let id = SharedString::from(format!("note-flight-{}", item.id));
    let color = p.muted_foreground;
    let fly = div().relative().w_full().h(px(LINE_HEIGHT)).with_animation(
        id,
        Animation::new(note_flight::TOTAL),
        move |d, along| {
            let frame = note_flight::frame(kind, along, note_flight::LIFT);
            let dots = frame.dots.iter().map(|dot| {
                div()
                    .absolute()
                    .left(relative(dot.x))
                    .top(px(dot.y))
                    .size(px(3.))
                    .rounded_full()
                    .bg(color)
                    .opacity(dot.opacity)
            });
            d.children(dots).child(
                div()
                    .absolute()
                    .left(relative(frame.x))
                    .top(px(frame.y))
                    .opacity(frame.opacity)
                    .child(ink::mark(&aere_ink::NOTE, color)),
            )
        },
    );
    let overlay = div()
        .absolute()
        .top_0()
        .left_0()
        .right_0()
        .h(px(LINE_HEIGHT))
        .child(fly);
    #[cfg(all(test, feature = "test-support"))]
    let overlay = overlay.debug_selector(|| "note flight".into());
    overlay.into_any_element()
}

/// Unfolds what a thread wrote.
fn whole(item: &Item) -> ItemId {
    ItemId(format!("fold:{}", item.id.0))
}

/// All of the message of a line is shown.
pub(crate) fn is_open(state: &ThreadState, model: &ThreadModel, ix: usize) -> bool {
    let item = model.items.get(ix);
    item.is_some_and(|item| {
        let is_one = Note::of(item).is_some_and(|note| note.kind == Kind::Wrote);
        is_one && state.is_expanded(&whole(item), false)
    })
}

/// Keeps how much room the element it is in has, for what is counted or cut by that. It is drawn again if that changed.
fn measures(state: &ThreadState) -> impl IntoElement {
    let width = state.row_width.clone();
    gpui_kit::canvas(
        move |bounds, window, _| {
            let now = Some(bounds.size.width);
            if width.replace(now) != now {
                window.on_next_frame(|window, _| window.refresh());
            }
        },
        |_, _, _, _| {},
    )
    .absolute()
    .size_full()
}

/// Plain words of a line, with the spaces at their ends.
fn spaced(words: &str) -> Div {
    div().flex_none().child(unbroken(words))
}

/// A space at an end would be left out.
fn unbroken(words: &str) -> SharedString {
    let end = |words: &str| words.starts_with(' ') || words.ends_with(' ');
    if !end(words) {
        return words.to_owned().into();
    }
    let inner = words.trim();
    let (before, after) = words.split_once(inner).unwrap_or_default();
    let still = |spaces: &str| "\u{a0}".repeat(spaces.len());
    format!("{}{inner}{}", still(before), still(after)).into()
}

/// A thread's name. A press shows the thread. `is_asked`: one without a number is a chat of another project's, or of none.
#[allow(clippy::too_many_arguments)]
fn name(
    item: &Item,
    at: usize,
    named: &Named,
    is_asked: bool,
    is_one_of_many: bool,
    has_words: bool,
    store: &Entity<AppStore>,
    p: &Palette,
) -> gpui_kit::Stateful<Div> {
    let name = div()
        .id(SharedString::from(format!("news-from-{}-{at}", item.id)))
        .truncate()
        .flex_shrink(1.)
        .map(|d| match is_one_of_many {
            true => d.min_w(px(40.)),
            // The words keep at least half of the line.
            false if has_words => d.flex_none().max_w(relative(0.5)),
            false => d.min_w_0(),
        })
        .child(SharedString::from(named.title().to_owned()));
    #[cfg(all(test, feature = "test-support"))]
    let name = name.debug_selector(move || match at {
        0 => "news from".into(),
        at => format!("news from {at}"),
    });
    let words = crate::text::plain_summary(&named.words, WORDS_IN_TIP);
    let tip = match words.is_empty() {
        true => named.whole(),
        false => format!("{}\n{words}", named.whole()),
    };
    let name = name.tooltip(super::thread_row::tip(tip));
    let (store, color) = (store.clone(), p.foreground);
    let id = named.opens.clone();
    let elsewhere = (is_asked && named.label.is_none()).then(|| named.title.clone());
    name.says(format!("Open {}", named.whole()))
        .cursor_pointer()
        .hover(move |d| d.text_color(color).underline())
        .on_click(move |_, _, cx| {
            let (id, elsewhere) = (id.clone(), elsewhere.as_deref());
            store.update(cx, |s, cx| s.open_named(id, elsewhere, cx));
        })
}

/// "· 2 steps, reply": what the coordinator did about news while other threads still worked.
fn folded(
    thread: &Entity<ThreadState>,
    state: &ThreadState,
    model: &ThreadModel,
    line: usize,
    p: &Palette,
) -> Option<AnyElement> {
    let news = &model.items[*state.passing.folds.get(&line)?];
    let words = folded_words(&model.items, news)?;
    let is_open = state.is_expanded(&crate::store::opens_news(news), false);
    let (thread, news) = (thread.clone(), news.clone());
    let button = div().id(SharedString::from(format!("folded-{}", news.id)));
    #[cfg(all(test, feature = "test-support"))]
    let button = button.debug_selector(|| "folded".into());
    let button = button
        .flex_none()
        .pl(px(STEPS_AT))
        .cursor_pointer()
        .hover(|d| d.text_color(p.foreground))
        .unfolds(words.clone(), is_open)
        .on_click(move |_, _, cx| {
            thread.update(cx, |t, cx| t.toggle_news(&news, cx));
        })
        .child(format!("\u{b7} {words}"));
    Some(button.into_any_element())
}

/// All that a thread wrote: an agent's Markdown.
fn message_of(
    item: &Item,
    from: Option<&Named>,
    state: &ThreadState,
    model: &ThreadModel,
    store: &Entity<AppStore>,
    cx: &App,
) -> AnyElement {
    let ItemBody::UserMessage { text, .. } = &item.body else {
        return div().into_any_element();
    };
    // The files it names are where it works.
    let id = from.and_then(|from| from.opens.clone());
    let there = id.and_then(|id| Some((store.read(cx).known(&id)?.cwd?, id)));
    let (cwd, id) = there.unwrap_or_else(|| (model.thread.cwd.clone(), model.thread.id.clone()));
    let view = match state.markdown.get(&item.id) {
        Some(read) => crate::text::view(read),
        None => crate::text::markdown(
            SharedString::from(format!("news-md-{}", item.id)),
            user_markdown(text.trim()),
        )
        .selectable(true),
    };
    let words = div().child(reply_text_view(view, cwd, Some(id), &Palette::of(cx)));
    #[cfg(all(test, feature = "test-support"))]
    let words = words.debug_selector(|| "whole message".into());
    words.into_any_element()
}

fn start_words(role: Option<&ThreadRole>) -> &'static str {
    match role {
        Some(ThreadRole::Thread {
            started_by: StartedBy::Plan,
            ..
        }) => "Started from the coordinator\u{2019}s plan",
        _ => "Started by the coordinator",
    }
}

/// All there is of the message a thread began with, if the person didn't write it.
fn started(model: &ThreadModel, item: &Item, p: &Palette) -> AnyElement {
    let words = start_words(model.thread.role.as_ref());
    let line = crate::reader::line(SharedString::from(format!("starts-{}", item.id)), words);
    #[cfg(all(test, feature = "test-support"))]
    let line = line.debug_selector(|| "started by".into());
    line.text_center()
        .truncate()
        .text_size(crate::ask::sheet::points(12.5))
        .text_color(p.muted_foreground)
        .into_any_element()
}

/// More threads aren't named, however wide the window is.
#[cfg(test)]
const MOST_NAMED: usize = 8;

/// So many of `all` are named: at least one.
#[cfg(test)]
fn most_that_fit(all: usize, fits: impl Fn(usize) -> bool) -> usize {
    let most = all.clamp(1, MOST_NAMED);
    (1..=most).rev().find(|count| fits(*count)).unwrap_or(1)
}

/// How many reported updates in `away` need the person's attention (`Waiting` or `Failed`).
pub(crate) fn away_needs_count(away: &AwayLine) -> usize {
    away.parts()
        .iter()
        .filter(|part| matches!(part.standing, Standing::Waiting | Standing::Failed))
        .count()
}

/// Short label for the folded away catch-up pill (`a7` Option B):
/// `"<N> updates while away · <duration>"` (singular `"1 update while away · <duration>"`).
pub(crate) fn away_pill_label(away: &AwayLine) -> String {
    let count = away.parts().len();
    let noun = if count == 1 { "update" } else { "updates" };
    let duration = one_line(&away.away, 40);
    let duration = if duration.is_empty() {
        "a moment".to_owned()
    } else {
        duration
    };
    format!("{count} {noun} while away \u{b7} {duration}")
}

/// Short human standing label for an expanded bullet row inside the away catch-up pill.
pub(crate) fn away_standing_label(standing: Standing) -> &'static str {
    match standing {
        Standing::Waiting => "Waiting for you",
        Standing::Failed => "Problem",
        Standing::Finished => "Finished",
        Standing::Reported => "Reported",
        Standing::Paused => "Paused",
        Standing::Working => "Working",
    }
}

/// One scannable clickable bullet inside an expanded away catch-up pill (`a7` Option B).
fn away_bullet(
    store: &Entity<AppStore>,
    item: &Item,
    ix: usize,
    part: &AwayPart,
    p: &Palette,
) -> AnyElement {
    let target = thread_in(&item.thread_id, part.thread);
    let dot_color = match part.standing {
        Standing::Waiting => p.warning,
        Standing::Failed => p.red,
        Standing::Finished => p.success,
        Standing::Working => p.accent,
        Standing::Reported | Standing::Paused => p.faint_foreground,
    };
    let label = one_line(&part.label, 20);
    let title_words = match part.phrase.as_ref() {
        Some(phrase) => one_line(phrase.as_str(), TITLE_CHARACTERS),
        None => one_line(&part.title, TITLE_CHARACTERS),
    };
    let standing = away_standing_label(part.standing);
    let display_name = if label.is_empty() {
        title_words.clone()
    } else {
        format!("{label} \u{b7} {title_words}")
    };
    let store = store.clone();
    let bullet = h_flex()
        .id(SharedString::from(format!("away-part-{}-{ix}", item.id)))
        .w_full()
        .items_center()
        .gap(px(8.))
        .px(px(10.))
        .py(px(6.))
        .rounded(px(8.))
        .cursor_pointer()
        .text_size(crate::ask::sheet::points(12.5))
        .hover(|d| d.bg(p.hover))
        .says(format!("Open {display_name} ({standing})"))
        .on_click(move |_, _, cx| {
            let id = target.clone();
            store.update(cx, |s, cx| s.open_named(Some(id), None, cx));
        });
    #[cfg(all(test, feature = "test-support"))]
    let bullet = bullet.debug_selector(move || format!("away bullet {ix}"));
    bullet
        .child(div().flex_none().size(px(6.5)).rounded_full().bg(dot_color))
        .children((!label.is_empty()).then(|| {
            div()
                .flex_none()
                .font_family(p.mono.clone())
                .text_size(crate::ask::sheet::points(11.5))
                .font_weight(FontWeight::MEDIUM)
                .text_color(p.muted_foreground)
                .child(label)
        }))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_color(p.foreground)
                .child(title_words),
        )
        .child(
            div()
                .flex_none()
                .text_size(crate::ask::sheet::points(11.5))
                .font_weight(FontWeight::MEDIUM)
                .text_color(match part.standing {
                    Standing::Waiting => p.warning,
                    Standing::Failed => p.red,
                    _ => p.muted_foreground,
                })
                .child(standing),
        )
        .into_any_element()
}

/// What the person missed: a compact folded catch-up pill (`a7` Option B) under a quiet rippled
/// ink divider that expands into scannable clickable bullets linking straight to each thread.
pub(crate) fn away(
    thread: &Entity<ThreadState>,
    store: &Entity<AppStore>,
    state: &ThreadState,
    item: &Item,
    away: &AwayLine,
    p: &Palette,
) -> AnyElement {
    let size = crate::ask::sheet::points(13.);
    let heading = format!("New \u{b7} away {}", one_line(&away.away, 40));
    let fold_key = ItemId(format!("away-fold:{}", item.id.0));
    let is_open = state.is_expanded(&fold_key, false);
    let summary = away_pill_label(away);
    let needs = away_needs_count(away);
    let needs_label = (needs > 0).then(|| {
        if needs == 1 {
            "1 needs you".to_owned()
        } else {
            format!("{needs} need you")
        }
    });
    let chevron = if is_open {
        IconName::ChevronUp
    } else {
        IconName::ChevronDown
    };
    let toggled = thread.clone();
    let accessible = match &needs_label {
        Some(needs) => format!("{summary}, {needs}"),
        None => summary.clone(),
    };
    let pill = h_flex()
        .id(SharedString::from(format!("away-pill-{}", item.id)))
        .h(px(28.))
        .items_center()
        .gap(px(8.))
        .px(px(12.))
        .rounded_full()
        .border_1()
        .border_color(p.border)
        .bg(p.elevated)
        .cursor_pointer()
        .text_size(crate::ask::sheet::points(12.5))
        .hover(|d| d.bg(p.hover))
        .unfolds(accessible, is_open)
        .on_click(move |_, _, cx| {
            let key = fold_key.clone();
            toggled.update(cx, |t, cx| t.toggle(key, false, cx));
        })
        .when(needs > 0, |d| {
            d.child(div().flex_none().size(px(7.)).rounded_full().bg(p.warning))
        })
        .child(
            div()
                .min_w_0()
                .truncate()
                .font_weight(FontWeight::MEDIUM)
                .text_color(p.foreground)
                .child(summary),
        )
        .children(needs_label.map(|words| {
            div()
                .flex_none()
                .text_color(p.warning)
                .font_weight(FontWeight::SEMIBOLD)
                .child(format!("\u{b7} {words}"))
        }))
        .child(
            Icon::new(chevron)
                .xsmall()
                .flex_none()
                .text_color(p.muted_foreground),
        );
    #[cfg(all(test, feature = "test-support"))]
    let pill = pill.debug_selector(|| "away said".into());
    let title = div()
        .id(SharedString::from(format!("away-title-{}", item.id)))
        .heads(heading.clone(), 3)
        .min_w_0()
        .truncate()
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(p.red)
        .child(heading);
    #[cfg(all(test, feature = "test-support"))]
    let title = title.debug_selector(|| "away title".into());
    let show_all_store = store.clone();
    v_flex()
        .relative()
        .text_size(size)
        .gap(px(10.))
        .child(
            h_flex()
                .gap(px(14.))
                .items_center()
                .child(ink::ripples(p))
                .child(title)
                .child(ink::ripples(p)),
        )
        .child(h_flex().w_full().justify_start().child(pill))
        .when(is_open, |d| {
            d.child(
                v_flex()
                    .w_full()
                    .max_w(px(560.))
                    .rounded(px(12.))
                    .border_1()
                    .border_color(p.border)
                    .bg(p.elevated)
                    .p(px(5.))
                    .gap(px(2.))
                    .children(
                        away.parts()
                            .iter()
                            .enumerate()
                            .map(|(ix, part)| away_bullet(store, item, ix, part, p)),
                    )
                    .when(away.parts().len() > 1, |d| {
                        let all_btn = div()
                            .id(SharedString::from(format!("away-all-{}", item.id)))
                            .px(px(6.))
                            .py(px(3.))
                            .rounded(px(6.))
                            .cursor_pointer()
                            .text_size(crate::ask::sheet::points(11.5))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(p.muted_foreground)
                            .hover(|d| d.bg(p.hover).text_color(p.foreground))
                            .says("Show all threads")
                            .child("Show all threads")
                            .on_click(move |_, _, cx| {
                                show_all_store.update(cx, |_, cx| {
                                    cx.emit(StoreEvent::ShowThreads);
                                });
                            });
                        #[cfg(all(test, feature = "test-support"))]
                        let all_btn = all_btn.debug_selector(|| "away all".into());
                        d.child(h_flex().justify_end().px(px(6.)).pt(px(2.)).child(all_btn))
                    }),
            )
        })
        .into_any_element()
}

#[cfg(test)]
type Range = std::ops::Range<usize>;

/// Where in the line something can be pressed: a thread, or for `None` the list of them.
#[cfg(test)]
type Link = (Range, Option<ThreadId>);

/// On one line, with the spaces at its ends.
#[cfg(test)]
fn shown(piece: &Piece) -> String {
    crate::command_text::words_on_a_line(&piece.words(), TITLE_CHARACTERS)
}

/// The line's text, what of it is bold, and its links.
#[cfg(test)]
fn laid_out(away: &AwayLine, chat: &ThreadId, count: usize) -> (String, Vec<Range>, Vec<Link>) {
    let (mut text, mut bold, mut links) = (String::new(), vec![], vec![]);
    for piece in away.pieces(count) {
        let start = text.len();
        text.push_str(&shown(&piece));
        let range = start..text.len();
        match piece {
            Piece::Bold(_) => bold.push(range),
            Piece::Text(_) => {}
            Piece::Part(part) => links.push((range, Some(thread_in(chat, part.thread)))),
            Piece::More(_) => links.push((range, None)),
        }
    }
    (text, bold, links)
}

#[cfg(test)]
#[path = "passing_tests.rs"]
mod tests;
