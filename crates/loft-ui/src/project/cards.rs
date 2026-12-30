// Changed for Aere Agents: new here.
//! What the project's threads do, in their coordinator's chat: a quiet line for each thing that happened, and a card where one of them waits for
//! the person, who can answer it right there. Titles, reports and questions are an agent's words: shown as such, never followed.

use crate::ask::AskForm;
use crate::ask::sheet::{paper, points};
use crate::buttons::{self};
use crate::items::{Who, news_line, news_name, plain};
use crate::reader::Says as _;
use crate::store::{AppStore, Row, ThreadState};
use crate::theme::Palette;
use aere_inbox::{AwayLine, NOT_ALL, Piece};
use aere_wire::{CardKind, Id};
use gpui_kit::component::button::Button;
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::{
    AnyElement, App, AppContext as _, Entity, FontWeight, HighlightStyle, InteractiveElement as _,
    InteractiveText, IntoElement, ParentElement as _, SharedString,
    StatefulInteractiveElement as _, Styled as _, StyledText, UnderlineStyle, Window, div,
    prelude::FluentBuilder as _, px,
};
use loft_client::model::ThreadModel;
use loft_protocol::{
    CardPress, DecisionKind, Item, ItemBody, ItemId, Question, QuestionOption, RequestId,
    RequestKind, RequestStatus, RuntimeRequest, ThreadId,
};
use serde::Deserialize as _;

/// How many threads the line about what the person missed names before "+5 more".
const AWAY_PARTS: usize = 3;
/// A title on a card at the longest. The engine keeps them shorter.
pub(super) const TITLE_CHARACTERS: usize = 200;
/// More lines than these are run together.
const MOST_LINES: usize = 12;

/// The thread a card in `chat` names. The engine's own requests have ids in small letters, cards write them the way the iPhone does, in
/// capitals. What another machine's chat names is on that machine.
fn thread_in(chat: &ThreadId, id: Id) -> ThreadId {
    match chat.is_there() {
        Some((machine, _)) => ThreadId::there(machine, &id.to_string()),
        None => ThreadId(uuid::Uuid::from(id).to_string()),
    }
}

pub(super) fn one_line(text: &str, most: usize) -> String {
    crate::command_text::words_on_a_line(text, most)
        .trim()
        .to_owned()
}

/// A card that a thread waits on, or did.
pub(crate) struct Asks {
    pub thread: ThreadId,
    /// As it was when it asked.
    title: String,
    pub request: RequestId,
    pub wants: Wants,
    pub answer: Option<String>,
}

/// The request this card is about, and whether it waits.
pub(crate) fn request_of(item: &Item) -> Option<(RequestId, bool)> {
    let asks = Asks::of(item)?;
    Some((asks.request, asks.answer.is_none()))
}

pub(crate) enum Wants {
    Permission {
        tool: String,
        kind: String,
        offers_always: bool,
        no_always: Option<String>,
    },
    Question(Box<aere_wire::Question>),
}

impl Wants {
    /// After the thread's name.
    pub fn words(&self) -> &'static str {
        match self {
            Self::Question(_) => "Has a question",
            Self::Permission { tool, kind, .. } => match kind.as_str() {
                "plan" => "Has a plan for you",
                "secret" => "Needs a secret",
                "edit" => "Wants to change files",
                _ if tool.starts_with(RUN) => "Wants to run a command",
                _ => "Wants to use a tool",
            },
        }
    }
}

const RUN: &str = "Run: ";

impl Asks {
    /// The card's thread asks something, if that is what the card is.
    pub fn of(item: &Item) -> Option<Self> {
        let ItemBody::Card { card, .. } = &item.body else {
            return None;
        };
        Self::read(card, &item.thread_id)
    }

    /// `chat`: the one the card is in.
    pub fn read(card: &serde_json::Value, chat: &ThreadId) -> Option<Self> {
        let request = |id: &str, thread: &ThreadId| {
            if thread.is_there().is_some() {
                // It goes back with the card, never as a request of this computer's.
                return Some(crate::workspace::machines::request_there(thread, id));
            }
            let id = uuid::Uuid::parse_str(id).ok()?;
            Some(RequestId(id.to_string()))
        };
        match CardKind::deserialize(&card["kind"]).ok()? {
            CardKind::Permission {
                thread,
                thread_title,
                request: id,
                tool,
                tool_kind: kind,
                offers_always,
                no_always,
                answer,
            } => Some(Self {
                request: request(&id, &thread_in(chat, thread))?,
                thread: thread_in(chat, thread),
                title: thread_title,
                wants: Wants::Permission {
                    tool,
                    kind,
                    offers_always,
                    no_always,
                },
                answer,
            }),
            CardKind::Question {
                thread,
                thread_title,
                request: id,
                question,
                answer,
            } => Some(Self {
                request: request(&id, &thread_in(chat, thread))?,
                thread: thread_in(chat, thread),
                title: thread_title,
                wants: Wants::Question(Box::new(question)),
                answer,
            }),
            _ => None,
        }
    }

    /// The question as the form takes it. `None`: a secret is only typed in the thread itself, into the field that hides it.
    fn form(&self) -> Option<RuntimeRequest> {
        let Wants::Question(question) = &self.wants else {
            return None;
        };
        if question.is_secret {
            return None;
        }
        let options = question.options.iter().map(|option| QuestionOption {
            label: one_line(&option.label, TITLE_CHARACTERS),
            description: option.detail.as_deref().map(in_sight).unwrap_or_default(),
        });
        let asked = Question {
            id: String::new(),
            header: String::new(),
            question: in_sight(&question.text),
            options: options.collect(),
            multi_select: question.multi_select,
            allow_other: question.allows_other,
            secret: false,
        };
        Some(RuntimeRequest {
            id: self.request.clone(),
            thread_id: self.thread.clone(),
            turn_id: None,
            item_id: None,
            kind: RequestKind::Question,
            title: String::new(),
            detail: serde_json::json!({ "questions": [asked] }),
            options: vec![DecisionKind::AllowOnce, DecisionKind::Deny],
            status: RequestStatus::Open,
            decision: None,
            opened_at_ms: 0,
            reply: None,
        })
    }

    /// Who asks: the thread, and the tool server that asks through it. The number comes first, since a thread may be called what another is.
    fn who(&self, store: &AppStore) -> String {
        let title = title_now(store, &self.thread, &self.title);
        let who = match store.known(&self.thread).and_then(|t| t.label) {
            Some(label) => format!("{label} · {title}"),
            None => title,
        };
        match &self.wants {
            Wants::Question(question) if question.source.is_some() => {
                let source = question.source.as_deref().unwrap_or_default();
                format!("{who} · {}", one_line(source, TITLE_CHARACTERS))
            }
            _ => who,
        }
    }
}

/// What a thread is called now, or was when the card came.
fn title_now(store: &AppStore, thread: &ThreadId, then: &str) -> String {
    let now = store.known(thread).map(|t| t.title);
    let title = one_line(now.as_deref().unwrap_or(then), TITLE_CHARACTERS);
    if title.is_empty() {
        "A thread".to_owned()
    } else {
        title
    }
}

fn who(store: &AppStore, thread: &ThreadId, then: &str, after: &str) -> Who {
    let there = store.known(thread);
    Who {
        name: format!("{}{after}", title_now(store, thread, then)).into(),
        opens: there.as_ref().map(|_| thread.clone()),
        cwd: there.and_then(|t| t.cwd),
    }
}

/// An agent's words as they were written, but not so many lines that the start is pushed out of sight.
pub(super) fn in_sight(text: &str) -> String {
    let text = crate::command_text::words(text);
    match text.lines().count() > MOST_LINES {
        true => text.lines().collect::<Vec<_>>().join(" "),
        false => text,
    }
}

/// What a card says was made, on this computer.
fn artifact_of(item: &Item) -> Option<aere_wire::ArtifactCard> {
    let ItemBody::Card { card, .. } = &item.body else {
        return None;
    };
    if item.thread_id.is_there().is_some() || card["kind"].get("artifact").is_none() {
        return None;
    }
    match CardKind::deserialize(&card["kind"]).ok()? {
        CardKind::Artifact { artifact } => Some(artifact),
        _ => None,
    }
}

/// Whether a question of one of its threads waits in a coordinator's chat: then nobody knows which one a message there answers.
pub(crate) fn has_a_threads_question(model: &ThreadModel) -> bool {
    model.items.iter().any(|item| {
        Asks::of(item).is_some_and(|asks| {
            let is_question = matches!(asks.wants, Wants::Question(_));
            is_question && asks.answer.is_none() && asks.thread != model.thread.id
        })
    })
}

/// The form of a question that comes on the screen, made once and kept while the question is open: what was picked stays picked.
pub(crate) fn ensure(
    thread: &Entity<ThreadState>,
    store: &Entity<AppStore>,
    row: usize,
    window: &mut Window,
    cx: &mut App,
) {
    let state = thread.read(cx);
    let Some(model) = state.model.as_ref() else {
        return;
    };
    let Some(Row::Item(ix)) = state.rows.get(row) else {
        return;
    };
    if let Some(artifact) = artifact_of(&model.items[*ix]) {
        return super::made::ensure(&artifact, store, cx);
    }
    let Some(asks) = Asks::of(&model.items[*ix]) else {
        return;
    };
    if asks.answer.is_some() || state.card_forms.contains_key(&asks.request) {
        return;
    }
    let Some(request) = asks.form() else { return };
    let project = model.thread.project_id.clone();
    let who: SharedString = asks.who(store.read(cx)).into();
    let store = store.clone();
    let form = cx.new(|cx| AskForm::on_card(project, request, store, who, window, cx));
    thread.update(cx, |t, _| t.card_forms.insert(asks.request, form));
}

pub(crate) fn render(
    thread: &Entity<ThreadState>,
    store: &Entity<AppStore>,
    state: &ThreadState,
    model: &ThreadModel,
    item: &Item,
    p: &Palette,
    cx: &App,
) -> AnyElement {
    let ItemBody::Card { card, words } = &item.body else {
        return div().into_any_element();
    };
    // One about a deleted thread is empty.
    if words.is_empty() {
        return div().into_any_element();
    }
    let there = store.read(cx);
    if let Ok(away) = AwayLine::deserialize(&card["kind"]["away"]) {
        return away_line(thread, store, state, item, &away, p);
    }
    if let Some(asks) = Asks::of(item) {
        if let Some(answer) = &asks.answer {
            return answered(store, there, item, &asks, answer, p);
        }
        if let Some(form) = state.card_forms.get(&asks.request) {
            return form.clone().into_any_element();
        }
        return waits(store, there, model, item, &asks, p, cx);
    }
    let line = |who: Who, text: &str| news_line(thread, store, state, model, item, who, text, p);
    match CardKind::deserialize(&card["kind"]) {
        Ok(CardKind::ThreadStarted {
            thread: id, title, ..
        }) => {
            let who = who(there, &thread_in(&item.thread_id, id), &title, "");
            quiet(p)
                .child(div().flex_none().child("Started"))
                .child(news_name(who, item, store, p).min_w_0())
                .into_any_element()
        }
        // To somebody outside the project.
        Ok(CardKind::Asked {
            thread: id,
            name,
            text,
        }) => {
            let id = thread_in(&item.thread_id, id);
            let name = one_line(&name, TITLE_CHARACTERS);
            let there = Who {
                name: format!("Wrote to {name}:").into(),
                opens: there.known(&id).map(|_| id),
                // The words are of this chat's agent, and so are the files it names.
                cwd: None,
            };
            line(there, &text)
        }
        Ok(CardKind::Report {
            thread: Some(id),
            from,
            text,
        }) => line(
            who(there, &thread_in(&item.thread_id, id), &from, ":"),
            &text,
        ),
        Ok(CardKind::Ended {
            thread: Some(id),
            from,
            text,
            how,
        }) => {
            let (says, text) = ending(&how, text.trim());
            let who = who(there, &thread_in(&item.thread_id, id), &from, says);
            line(who, &text)
        }
        Ok(CardKind::Plan { items }) => {
            super::plan::render(thread, store, state, model, item, &items, p, cx)
        }
        Ok(CardKind::Artifact { .. }) if item.thread_id.is_there().is_some() => {
            crate::workspace::machines::artifact_there(store, item, words.clone(), p)
        }
        Ok(CardKind::Artifact { artifact }) => {
            super::made::chat_card(&artifact, item, store, p, cx)
        }
        Ok(CardKind::ProjectChange {
            record,
            words,
            state,
            ..
        }) => {
            let record = record.map(|id| uuid::Uuid::from(id).to_string());
            let project = &model.thread.project_id;
            super::changes::line(store, item, project, card, (record, &words, &state), p, cx)
        }
        _ => quiet(p)
            .child(div().min_w_0().child(crate::command_text::words(words)))
            .into_any_element(),
    }
}

fn quiet(p: &Palette) -> gpui_kit::Div {
    h_flex()
        .items_start()
        .gap_1p5()
        .text_sm()
        .text_color(p.muted_foreground)
}

/// What a thread asked, and what the person said. In words, not as Markdown: the command is an agent's.
fn answered(
    store: &Entity<AppStore>,
    there: &AppStore,
    item: &Item,
    asks: &Asks,
    answer: &str,
    p: &Palette,
) -> AnyElement {
    div()
        .relative()
        .rounded(px(14.))
        .bg(p.muted)
        .px(px(16.))
        .py(px(12.))
        .child(words(
            &one_line(answer, TITLE_CHARACTERS),
            there,
            asks,
            None,
            p,
        ))
        .child(h_flex().pt(px(8.)).ml(px(-9.)).child(view_thread(
            buttons::bare,
            store,
            item,
            asks,
            "View thread",
        )))
        .into_any_element()
}

/// "Needs you · t3 · Fix the grid", what the thread asks, and why it can't be allowed for good.
fn words(
    first: &str,
    there: &AppStore,
    asks: &Asks,
    why: Option<String>,
    p: &Palette,
) -> gpui_kit::Div {
    let asked = match &asks.wants {
        Wants::Permission { tool, kind, .. } => permission_words(tool, kind),
        Wants::Question(question) => in_sight(&question.text),
    };
    // On another machine: on which.
    let is_command = matches!(&asks.wants, Wants::Permission { tool, .. } if tool.starts_with(RUN));
    let machine = (there.machine_of(&asks.thread).filter(|_| is_command))
        .map(|name| format!(" \u{b7} {}", one_line(name, TITLE_CHARACTERS)));
    let machine = machine.unwrap_or_default();
    let who = format!("{first} \u{b7} {}{machine}", asks.who(there));
    v_flex()
        .min_w_0()
        .gap(px(4.))
        .child(
            div()
                .id("who asks")
                .heads(who.clone(), 3)
                .truncate()
                .text_size(points(12.5))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(p.muted_foreground)
                .child(who),
        )
        .child(
            (crate::reader::line("what", asked))
                .min_w_0()
                .text_size(points(14.)),
        )
        .children(why.map(|why| {
            let line = div().id("why not").reads(why.clone());
            #[cfg(all(test, feature = "test-support"))]
            let line = line.debug_selector(|| "card why not".to_owned());
            line.text_size(points(13.))
                .text_color(p.muted_foreground)
                .child(why)
        }))
}

/// "Run: npm test", as the engine wrote it. What an agent wrote can't hide in it.
fn permission_words(tool: &str, kind: &str) -> String {
    // The engine marks one that isn't whole with a word at its end.
    let (tool, is_whole) = match tool.strip_suffix(NOT_ALL) {
        Some(start) => (start.trim_end_matches(" (more)"), false),
        None => (tool, true),
    };
    let more = if is_whole { "" } else { "\u{2026}" };
    let shown = crate::command_text::shown(tool);
    match (kind, tool.strip_prefix(RUN)) {
        ("plan", _) => "Approve its plan".to_owned(),
        ("secret", _) => shown,
        (_, Some(command)) => {
            let command = crate::command_text::shown(command);
            format!("Run commands: {command}{more}")
        }
        _ => format!("{shown}{more}"),
    }
}

/// Opens the thread the card is about.
fn view_thread(
    look: fn(SharedString) -> Button,
    store: &Entity<AppStore>,
    item: &Item,
    asks: &Asks,
    words: &'static str,
) -> Button {
    let (store, id) = (store.clone(), asks.thread.clone());
    let button = look(SharedString::from(format!("card-view-{}", item.id)));
    #[cfg(all(test, feature = "test-support"))]
    let button = button.debug_selector(|| "card View".to_owned());
    button.label(words).on_click(move |_, _, cx| {
        let id = id.clone();
        store.update(cx, |s, cx| s.open_beside(id, cx));
    })
}

/// A permission somebody waits for, or a secret. The card allows only what it shows all of; or, for good, all that is like it in this
/// project, where the engine says that this would hold.
fn waits(
    store: &Entity<AppStore>,
    there: &AppStore,
    model: &ThreadModel,
    item: &Item,
    asks: &Asks,
    p: &Palette,
    cx: &App,
) -> AnyElement {
    let (may_allow, always, why, is_plan) = match &asks.wants {
        Wants::Permission {
            tool,
            kind,
            offers_always,
            no_always,
        } => {
            // Another machine takes a yes for good only from its own window.
            let is_here = asks.thread.is_there().is_none();
            let is_shown = kind != "plan" && kind != "secret";
            let whole = is_shown && !tool.ends_with(NOT_ALL);
            let why = no_always.as_deref().map(in_sight);
            (
                whole,
                is_shown && is_here && *offers_always,
                why,
                kind == "plan",
            )
        }
        Wants::Question(_) => (false, false, None, false),
    };
    let is_permission = matches!(asks.wants, Wants::Permission { .. });
    // What a yes for good covers is more than this step.
    let covers = match &asks.wants {
        Wants::Permission { kind, .. } => match kind.as_str() {
            "read" => "Read any file of the project",
            "search" => "Search all files of the project",
            "edit" => "Change any file of the project",
            "memory" => "Use the project\u{2019}s memory",
            _ => "Run exactly this command in this folder",
        },
        Wants::Question(_) => "",
    };
    let press = |press: CardPress| {
        let (store, project) = (store.clone(), model.thread.project_id.clone());
        let (thread, request) = (asks.thread.clone(), asks.request.clone());
        move |e: &gpui_kit::ClickEvent, _: &mut Window, cx: &mut App| {
            if crate::just_came::ignores(&store, &request, e, cx) {
                return;
            }
            let (project, press) = (project.clone(), press.clone());
            let (thread, request) = (thread.clone(), request.clone());
            store.update(cx, |s, cx| {
                s.press_card(project, thread, request, press, cx, |_| {})
            });
        }
    };
    let button = |look: fn(SharedString) -> Button, what: &'static str| {
        let button = look(SharedString::from(format!("card-{what}-{}", item.id)));
        #[cfg(all(test, feature = "test-support"))]
        let button = button.debug_selector(move || format!("card {what}"));
        button.tab_stop(false).label(what)
    };
    let view = |look, words| view_thread(look, store, item, asks, words);
    let deny = (is_permission && !is_plan).then(|| {
        let deny = button(buttons::soft, "Deny");
        deny.on_click(press(CardPress::Deny))
    });
    let always = always.then(|| {
        let allow = button(buttons::soft, "Always allow in this project");
        // (The kit tells a reader the tooltip as the button's description.)
        let allow = allow.tooltip(covers);
        allow.on_click(press(CardPress::AllowHere))
    });
    let allow = may_allow.then(|| {
        let allow = button(buttons::main, "Allow once");
        allow.on_click(press(CardPress::AllowOnce))
    });
    // Where it can't be allowed here, looking at the thread is what is left to do.
    let (extra, main) = match (is_plan, allow) {
        (true, _) => (None, view(buttons::main, "Read the plan")),
        (_, None) => (None, view(buttons::main, "View thread")),
        (_, Some(allow)) => (Some(view(buttons::bare, "View thread")), allow),
    };
    let answers = deny.into_iter().chain(always).chain([main]);
    let buttons = buttons::row(extra, answers).pt(px(8.));
    div()
        .relative()
        .child(paper(p))
        .child(crate::just_came::guard(store, &asks.request, cx))
        .child(
            // Red is for what waits on the person.
            div()
                .absolute()
                .left(px(5.5))
                .top(px(14.))
                .bottom(px(14.))
                .w(px(2.5))
                .rounded_full()
                .bg(p.red),
        )
        .child(
            v_flex()
                .relative()
                .px(px(16.))
                .py(px(12.))
                .child(words("Needs you", there, asks, why, p))
                .child(buttons),
        )
        .into_any_element()
}

/// What the person missed: each thread's words open it.
fn away_line(
    thread: &Entity<ThreadState>,
    store: &Entity<AppStore>,
    state: &ThreadState,
    item: &Item,
    away: &AwayLine,
    p: &Palette,
) -> AnyElement {
    let key = ItemId(format!("fold:{}", item.id.0));
    let count = if state.is_expanded(&key, false) {
        AwayLine::MAX_PARTS
    } else {
        AWAY_PARTS
    };
    let (text, bold, links) = laid_out(away, &item.thread_id, count);
    let link = HighlightStyle {
        underline: Some(UnderlineStyle {
            thickness: px(1.),
            color: Some(p.faint_foreground),
            wavy: false,
        }),
        ..Default::default()
    };
    let strong = HighlightStyle {
        font_weight: Some(FontWeight::SEMIBOLD),
        color: Some(p.foreground),
        ..Default::default()
    };
    let mut marks: Vec<_> = (bold.into_iter().map(|range| (range, strong)))
        .chain(links.iter().map(|(range, _)| (range.clone(), link)))
        .collect();
    marks.sort_by_key(|(range, _)| range.start);
    let (ranges, opens): (Vec<_>, Vec<_>) = links.into_iter().unzip();
    let (thread, store) = (thread.clone(), store.clone());
    div()
        .id(SharedString::from(format!("away-said-{}", item.id)))
        .reads(text.clone())
        .text_sm()
        .text_color(p.muted_foreground)
        .child(
            InteractiveText::new(
                SharedString::from(format!("away-{}", item.id)),
                StyledText::new(text).with_highlights(marks),
            )
            .on_click(ranges, move |ix, _, cx| match opens[ix].clone() {
                Some(id) => {
                    store.update(cx, |s, cx| {
                        // One that was deleted since has nothing to show.
                        if s.known(&id).is_some() {
                            s.open_beside(id, cx);
                        }
                    });
                }
                None => {
                    let key = key.clone();
                    thread.update(cx, |t, cx| t.toggle(key, false, cx));
                }
            }),
        )
        .into_any_element()
}

type Range = std::ops::Range<usize>;

/// Where in the line something can be pressed: a thread, or for `None` the rest of the line.
type Link = (Range, Option<ThreadId>);

/// The line's text, what of it is bold, and its links.
fn laid_out(away: &AwayLine, chat: &ThreadId, count: usize) -> (String, Vec<Range>, Vec<Link>) {
    let (mut text, mut bold, mut links) = (String::new(), vec![], vec![]);
    for piece in away.pieces(count) {
        let start = text.len();
        text.push_str(&one_line_spaced(&piece.words()));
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

/// On one line, with the spaces at its ends.
fn one_line_spaced(text: &str) -> String {
    crate::command_text::words_on_a_line(text, TITLE_CHARACTERS)
}

/// What stands behind a thread's name when it came to an end, and what after that.
fn ending(how: &str, text: &str) -> (&'static str, String) {
    match how {
        "Stuck" => (" is stuck:", text.to_owned()),
        // Its last words say it all when it simply finished.
        "Finished" if !text.is_empty() => (":", text.to_owned()),
        how => (":", format!("{}. {text}", one_line(how, 80))),
    }
}

/// The engine told the coordinator what its threads did, which the lines above say already. A press shows the words, and what the
/// coordinator did and wrote then, where that is folded into this line.
pub(crate) fn caught_up(
    thread: &Entity<ThreadState>,
    state: &ThreadState,
    item: &Item,
    text: &str,
    p: &Palette,
) -> AnyElement {
    let key = ItemId(format!("fold:{}", item.id.0));
    let is_open = state.is_expanded(&key, false);
    let toggle = {
        let (thread, item) = (thread.clone(), item.clone());
        move |_: &gpui_kit::ClickEvent, _: &mut Window, cx: &mut App| {
            thread.update(cx, |t, cx| t.toggle_news(&item, cx));
        }
    };
    let items = state.model.as_ref().map(|model| &model.items);
    let folded = items.and_then(|items| crate::store::folded_words(items, item));
    let line = h_flex()
        .id(SharedString::from(format!("caught-up-{}", item.id)))
        .gap_1()
        .items_center()
        .cursor_pointer()
        .hover(|d| d.text_color(p.foreground))
        .unfolds(
            match &folded {
                Some(folded) => format!("Caught up, {folded}"),
                None => "Caught up".to_owned(),
            },
            is_open,
        )
        .on_click(toggle)
        .child("Caught up")
        .children(folded.map(|folded| {
            let words = div().child(format!("\u{B7} {folded}"));
            #[cfg(all(test, feature = "test-support"))]
            let words = words.debug_selector(|| "folded".into());
            words
        }))
        .child(crate::items::chevron(is_open));
    let all = v_flex();
    #[cfg(all(test, feature = "test-support"))]
    let (all, line) = (
        all.debug_selector(|| "caught up".into()),
        line.debug_selector(|| "caught up words".into()),
    );
    all.items_start()
        .gap_1()
        .text_sm()
        .text_color(p.muted_foreground)
        .child(line)
        .when(is_open, |d| {
            d.child(div().min_w_0().child(plain(text.trim())))
        })
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;
    use aere_inbox::{AwayPart, Standing};
    use serde_json::json;

    const THREAD: &str = "0B6C7E52-3A1F-4C49-9E0C-6E8A5D2F1B34";
    const REQUEST: &str = "A3B0C1D2-1111-4222-8333-444455556666";

    fn permission(tool: &str, kind: &str) -> Asks {
        let card = json!({"id": THREAD, "kind": {"permission": {
            "thread": THREAD, "threadTitle": "Fix it", "requestID": REQUEST, "tool": tool, "toolKind": kind,
            "offersAlways": false,
        }}});
        Asks::read(&card, &ThreadId::new()).unwrap()
    }

    #[test]
    fn a_thread_that_cant_go_on_is_stuck() {
        let of = |how, text| {
            let (says, text) = ending(how, text);
            format!("Fix it{says} {text}")
        };
        assert_eq!(
            of("Stuck", "I need a key."),
            "Fix it is stuck: I need a key."
        );
        assert_eq!(of("Finished", "It works."), "Fix it: It works.");
        assert_eq!(of("Finished", ""), "Fix it: Finished. ");
        assert_eq!(of("Failed", "No plan."), "Fix it: Failed. No plan.");
    }

    #[test]
    fn the_engine_is_answered_with_its_own_ids() {
        let asks = permission("Run: ls", "execute");
        assert_eq!(asks.thread.0, THREAD.to_lowercase());
        assert_eq!(asks.request.0, REQUEST.to_lowercase());
    }

    #[test]
    fn what_another_machine_names_is_never_a_thread_or_a_request_here() {
        let card = json!({"id": THREAD, "kind": {"permission": {
            "thread": THREAD, "threadTitle": "Fix it", "requestID": REQUEST, "tool": "Run: ls", "toolKind": "execute",
            "offersAlways": false,
        }}});
        let asks = Asks::read(&card, &ThreadId::there("key", "CHAT")).unwrap();
        assert_eq!(asks.thread, ThreadId::there("key", THREAD));
        assert_ne!(asks.request.0, REQUEST.to_lowercase());
    }

    #[test]
    fn what_a_thread_wants_is_said_in_words() {
        let says = |tool, kind| permission(tool, kind).wants.words();
        assert_eq!(says("Run: ls", "execute"), "Wants to run a command");
        assert_eq!(says("Look up a word", "execute"), "Wants to use a tool");
        assert_eq!(says("Edit a.rs", "edit"), "Wants to change files");
        assert_eq!(says("The plan", "plan"), "Has a plan for you");
        assert_eq!(says("A key", "secret"), "Needs a secret");
    }

    #[test]
    fn a_secret_is_never_typed_on_a_card() {
        let question = |is_secret: bool| {
            let card = json!({"id": THREAD, "kind": {"question": {
                "thread": THREAD, "threadTitle": "Fix it", "requestID": REQUEST,
                "question": {
                    "text": "Which?", "options": [], "multiSelect": false, "allowsOther": true,
                    "isSecret": is_secret, "positionIndex": 0, "positionCount": 1,
                },
            }}});
            Asks::read(&card, &ThreadId::new()).unwrap()
        };
        assert!(question(false).form().is_some());
        assert!(question(true).form().is_none());
    }

    #[test]
    fn a_question_keeps_its_start_in_sight_and_shows_what_cant_be_seen() {
        assert_eq!(in_sight("One\ntwo\u{202e}"), "One\ntwo\\u{202e}");
        let long = "a line\n".repeat(MOST_LINES + 1);
        assert!(!in_sight(&long).contains('\n'));
    }

    #[test]
    fn words_of_the_line_open_their_thread() {
        let part = |n: u8, title: &str| AwayPart {
            thread: Id::from(uuid::Uuid::from_bytes([n; 16])),
            label: format!("t{n}"),
            title: title.into(),
            phrase: None,
            standing: Standing::Finished,
        };
        let away = AwayLine::new(
            vec![part(1, "One"), part(2, "T\nwo"), part(3, "Three")],
            "1 h".into(),
        );
        let (text, bold, links) = laid_out(&away, &ThreadId::new(), 2);
        assert_eq!(text, "Finished: One and T wo. +1 more");
        assert_eq!(&text[bold[0].clone()], "Finished:");
        let words = links
            .iter()
            .map(|(at, id)| (&text[at.clone()], id.is_some()));
        let words = words.collect::<Vec<_>>();
        assert_eq!(words, [("One", true), ("T wo", true), ("+1 more", false)]);
    }
}
