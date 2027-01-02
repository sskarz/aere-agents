// Changed for Aere Agents: new here.
//! What the project's threads do, in their coordinator's chat: a quiet line for each thing that happened (`passing`), and a card where one of
//! them waits for the person, who can answer it right there. Titles, reports and questions are an agent's words: shown as such, never followed.

use crate::ask::AskForm;
use crate::ask::sheet::{paper, points};
use crate::buttons::{self, Fits as _};
use crate::reader::Says as _;
use crate::store::{AppStore, Row, ThreadState};
use crate::theme::Palette;
use aere_inbox::{AwayLine, NOT_ALL};
use aere_wire::{CardKind, Id};
use gpui_kit::component::button::Button;
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::{
    AnyElement, App, AppContext as _, Entity, FontWeight, InteractiveElement as _, IntoElement,
    ParentElement as _, SharedString, Styled as _, Window, div, prelude::FluentBuilder as _, px,
};
use loft_client::model::ThreadModel;
use loft_protocol::{
    CardPress, DecisionKind, Item, ItemBody, Question, QuestionOption, RequestId, RequestKind,
    RequestStatus, RuntimeRequest, ThreadId,
};
use serde::Deserialize as _;

/// A title on a card at the longest. The engine keeps them shorter.
pub(super) const TITLE_CHARACTERS: usize = 200;
/// More lines than these are run together.
const MOST_LINES: usize = 12;
/// Compact question card visual line clamp (`a4` Option A).
const COMPACT_LINES: usize = 2;
const MAX_ARTIFACT_CHIPS: usize = 8;

/// Detects word-bounded artifact reference labels (`a1`, `a4`, `a12`, ...) in `text`,
/// skipping URLs, paths, hashes, and mixed alphanumeric identifiers.
pub(super) fn artifact_refs(text: &str) -> Vec<String> {
    let bytes = text.as_bytes();
    let mut found: Vec<String> = Vec::new();
    let mut i = 0;
    while i < bytes.len() && found.len() < MAX_ARTIFACT_CHIPS {
        if bytes[i] == b'a' {
            let before_ok = i == 0
                || !matches!(
                    bytes[i - 1],
                    b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'_' | b'/' | b'-' | b'.' | b':'
                );
            let mut j = i + 1;
            while j < bytes.len() && bytes[j].is_ascii_digit() {
                j += 1;
            }
            let digits = j - (i + 1);
            let after_ok = j == bytes.len()
                || !matches!(
                    bytes[j],
                    b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'_' | b'/' | b'-'
                );
            if before_ok && (1..=4).contains(&digits) && after_ok {
                let token = &text[i..j];
                if !found.iter().any(|existing| existing == token) {
                    found.push(token.to_owned());
                }
                i = j;
                continue;
            }
        }
        i += 1;
    }
    found
}

/// The thread a card in `chat` names. The engine's own requests have ids in small letters, cards write them the way the iPhone does, in
/// capitals. What another machine's chat names is on that machine.
pub(super) fn thread_in(chat: &ThreadId, id: Id) -> ThreadId {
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
const EDIT: &str = "Edit files: ";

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
            question: question_words(question, crate::ask::sheet::TEXT),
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

    /// Which thread asks. The number comes first, since a thread may be called what another is.
    fn who(&self, store: &AppStore) -> String {
        let title = title_now(store, &self.thread, &self.title);
        match store.known(&self.thread).and_then(|t| t.label) {
            Some(label) => format!("{label} · {title}"),
            None => title,
        }
    }
}

/// "Library: Which one? (1 of 3)". A tool server that asks through the agent is named first: nothing the agent wrote stands before it.
///
/// Longer than `most` characters its text is cut, never which one it is.
fn question_words(question: &aere_wire::Question, most: usize) -> String {
    question_words_with_lines(question, most, false)
}

/// Like [`question_words`], preserving bounded original line breaks when
/// `preserve_lines` is true (used when a compact question card is expanded).
pub(super) fn question_words_with_lines(
    question: &aere_wire::Question,
    most: usize,
    preserve_lines: bool,
) -> String {
    let text = if preserve_lines {
        crate::command_text::words(&question.text)
    } else {
        in_sight(&question.text)
    };
    format_question(question, &text, most)
}

/// Formats a question for display in a coordinator card: strips prose Markdown
/// on the intact multiline body BEFORE flattening long compact questions (`> MOST_LINES`)
/// or truncating to `most`, so fenced code blocks keep their boundaries and literal content.
pub(super) fn display_question_words(
    question: &aere_wire::Question,
    most: usize,
    preserve_lines: bool,
) -> String {
    let cleaned = crate::text::strip_markdown_multiline(&question.text);
    let text = if preserve_lines {
        crate::command_text::words(&cleaned)
    } else {
        in_sight(&cleaned)
    };
    format_question(question, &text, most)
}

fn format_question(question: &aere_wire::Question, text: &str, most: usize) -> String {
    let one = |words: &Option<String>| {
        let words = one_line(words.as_deref().unwrap_or_default(), TITLE_CHARACTERS);
        Some(words).filter(|words| !words.is_empty())
    };
    let mut words = String::new();
    if question.source.is_some() {
        let source = one(&question.source);
        let source = source.as_deref().unwrap_or("A tool");
        words.push_str(&format!("{source} (an MCP server) asks: "));
    }
    if let Some(header) = one(&question.header) {
        words.push_str(&format!("{header}: "));
    }
    let (at, count) = (question.position_index, question.position_count);
    let place = match count > 1 && (0..count).contains(&at) {
        true => format!(" ({} of {count})", at + 1),
        false => String::new(),
    };
    let room = most.saturating_sub(words.chars().count() + place.chars().count());
    match text.char_indices().nth(room.saturating_sub(1)) {
        Some((end, _)) if text.chars().count() > room => {
            words.push_str(&text[..end]);
            words.push('\u{2026}');
        }
        _ => words.push_str(text),
    }
    words.push_str(&place);
    words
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
    let needs_artifacts = Asks::of(&model.items[*ix]).and_then(|asks| {
        let Wants::Question(question) = &asks.wants else {
            return None;
        };
        (!artifact_refs(&question.text).is_empty()).then(|| model.thread.project_id.clone())
    });
    let new_form = Asks::of(&model.items[*ix])
        .filter(|asks| asks.answer.is_none() && !state.card_forms.contains_key(&asks.request))
        .and_then(|asks| {
            let request = asks.form()?;
            let project = model.thread.project_id.clone();
            let who: SharedString = asks.who(store.read(cx)).into();
            Some((asks.request, project, request, who))
        });
    if let Some(project_id) = needs_artifacts {
        store.update(cx, |s, cx| s.ensure_project_artifacts(project_id, cx));
    }
    let Some((req_id, project, request, who)) = new_form else {
        return;
    };
    let store = store.clone();
    let form = cx.new(|cx| AskForm::on_card(project, request, store, who, window, cx));
    thread.update(cx, |t, _| t.card_forms.insert(req_id, form));
}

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
    if state.passing.is_line(ix) {
        return super::passing::render(thread, store, state, model, ix, p, window, cx);
    }
    let item = &model.items[ix];
    let ItemBody::Card { card, words } = &item.body else {
        return div().into_any_element();
    };
    // One about a deleted thread is empty.
    if words.is_empty() {
        return div().into_any_element();
    }
    let there = store.read(cx);
    if let Ok(away) = AwayLine::deserialize(&card["kind"]["away"]) {
        return super::passing::away(thread, store, state, item, &away, p);
    }
    if let Some(asks) = Asks::of(item) {
        if let Some(answer) = &asks.answer {
            let expanded = state.expanded_cards.contains(&asks.request);
            return answered(
                thread, store, there, model, item, &asks, answer, expanded, p,
            );
        }
        if let Some(form) = state.card_forms.get(&asks.request) {
            return form.clone().into_any_element();
        }
        let expanded = state.expanded_cards.contains(&asks.request);
        return waits(thread, store, there, model, item, &asks, expanded, p, cx);
    }
    match CardKind::deserialize(&card["kind"]) {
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
/// Compact 2-visual-line clamping applies to these summaries and non-inline coordinator cards;
/// active interactive `AskForm` inline cards stay full-height so choices are never hidden.
#[allow(clippy::too_many_arguments)]
fn answered(
    thread: &Entity<ThreadState>,
    store: &Entity<AppStore>,
    there: &AppStore,
    model: &ThreadModel,
    item: &Item,
    asks: &Asks,
    answer: &str,
    expanded: bool,
    p: &Palette,
) -> AnyElement {
    let chips = match &asks.wants {
        Wants::Question(question) => {
            resolve_artifact_chips(there, &model.thread.project_id, &question.text)
        }
        Wants::Permission { .. } => Vec::new(),
    };
    div()
        .relative()
        .rounded(px(14.))
        .bg(p.muted)
        .px(px(16.))
        .py(px(12.))
        .child(words(
            thread,
            &one_line(answer, TITLE_CHARACTERS),
            there,
            asks,
            None,
            expanded,
            p,
        ))
        .children(artifact_chip_row(store, item, &chips))
        .child(h_flex().pt(px(8.)).ml(px(-9.)).child(view_thread(
            buttons::bare,
            store,
            item,
            asks,
            "View thread \u{2197}",
        )))
        .into_any_element()
}

/// Resolves candidate `aN` handles strictly against known artifacts for `project_id`.
/// Unresolved tokens or artifacts belonging to another project are excluded so they stay
/// plain text and never open an unrelated artifact or generic library.
pub(super) fn resolve_artifact_chips_in(
    known: &[loft_protocol::ArtifactInfo],
    project_id: &loft_protocol::ProjectId,
    text: &str,
) -> Vec<(String, loft_protocol::ArtifactId, String)> {
    artifact_refs(text)
        .into_iter()
        .filter_map(|handle| {
            let info = known
                .iter()
                .find(|info| info.project_id == *project_id && info.handle == handle)?;
            let accessible = if info.title.trim().is_empty() {
                format!("Open artifact {}", info.handle)
            } else {
                format!("Open artifact {}: {}", info.handle, info.title.trim())
            };
            Some((info.handle.clone(), info.id.clone(), accessible))
        })
        .collect()
}

fn resolve_artifact_chips(
    there: &AppStore,
    project_id: &loft_protocol::ProjectId,
    text: &str,
) -> Vec<(String, loft_protocol::ArtifactId, String)> {
    let known = there
        .project_artifacts
        .get(project_id)
        .map_or(&[][..], Vec::as_slice);
    resolve_artifact_chips_in(known, project_id, text)
}

/// Clickable artifact reference chips resolved strictly to validated project artifact IDs.
fn artifact_chip_row(
    store: &Entity<AppStore>,
    item: &Item,
    chips: &[(String, loft_protocol::ArtifactId, String)],
) -> Option<AnyElement> {
    if chips.is_empty() {
        return None;
    }
    let row = h_flex()
        .flex_wrap()
        .gap(px(6.))
        .pt(px(6.))
        .children(chips.iter().map(|(label, artifact_id, accessible)| {
            let store = store.clone();
            let id = SharedString::from(format!("card-art-{}-{label}", item.id));
            let artifact_id = artifact_id.clone();
            buttons::soft(id)
                .low()
                .label(label.clone())
                .accessibility_label(accessible.clone())
                .on_click(move |_, _, cx| {
                    let artifact_id = artifact_id.clone();
                    store.update(cx, |_, cx| {
                        cx.emit(crate::store::StoreEvent::OpenArtifact { artifact_id });
                    });
                })
        }));
    Some(row.into_any_element())
}

/// "Needs you · t3 · Fix the grid", what the thread asks, and why it can't be allowed for good.
#[allow(clippy::too_many_arguments)]
fn words(
    thread: &Entity<ThreadState>,
    first: &str,
    there: &AppStore,
    asks: &Asks,
    why: Option<String>,
    expanded: bool,
    p: &Palette,
) -> gpui_kit::Div {
    let (asked, is_question) = match &asks.wants {
        Wants::Permission { tool, kind, .. } => (permission_words(tool, kind), false),
        Wants::Question(question) => {
            // Process fences & Markdown before compact flattening or truncation.
            let text = display_question_words(question, crate::ask::sheet::TEXT, expanded);
            (text, true)
        }
    };
    // Always offer an expansion toggle on non-empty clamped questions so short questions
    // that wrap beyond two lines at narrow widths or larger text sizes remain expandable.
    let toggle = (is_question && (!asked.is_empty() || expanded)).then(|| {
        let (thread, req) = (thread.clone(), asks.request.clone());
        let label = if expanded { "Less" } else { "More\u{2026}" };
        let id = SharedString::from(format!("card-more-{}", asks.request));
        buttons::bare(id)
            .low()
            .ml(px(-4.))
            .label(label)
            .accessibility_label(if expanded {
                "Collapse question text"
            } else {
                "Expand question text"
            })
            .on_click(move |_, _, cx| {
                thread.update(cx, |t, cx| {
                    if !t.expanded_cards.remove(&req) {
                        t.expanded_cards.insert(req.clone());
                    }
                    cx.notify();
                });
            })
    });
    // On another machine: on which.
    let is_command = matches!(&asks.wants, Wants::Permission { tool, .. } if tool.starts_with(RUN));
    let machine = (there.machine_of(&asks.thread).filter(|_| is_command))
        .map(|name| format!(" \u{b7} {}", one_line(name, TITLE_CHARACTERS)));
    let machine = machine.unwrap_or_default();
    let who = format!("{first} \u{b7} {}{machine}", asks.who(there));
    let text_el = (crate::reader::line("what", asked))
        .min_w_0()
        .text_size(points(14.))
        .map(|d| {
            if is_question && !expanded {
                d.line_clamp(COMPACT_LINES)
            } else {
                d
            }
        });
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
        .child(text_el)
        .children(toggle.map(|b| h_flex().child(b)))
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
        // (Without the files' names the engine has only the tool's own words.)
        ("edit", _) if !tool.starts_with(EDIT) => format!("{EDIT}{shown}{more}"),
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
#[allow(clippy::too_many_arguments)]
fn waits(
    thread: &Entity<ThreadState>,
    store: &Entity<AppStore>,
    there: &AppStore,
    model: &ThreadModel,
    item: &Item,
    asks: &Asks,
    expanded: bool,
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
            "project" => "Use this project\u{2019}s Aere tools",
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
    let (main, look) = match (is_plan, allow) {
        (true, _) => (view(buttons::main, "Read the plan"), None),
        (_, None) => (view(buttons::main, "View thread \u{2197}"), None),
        (_, Some(allow)) => (allow, Some(view(buttons::bare, "View thread \u{2197}"))),
    };
    let chips = match &asks.wants {
        Wants::Question(q) => resolve_artifact_chips(there, &model.thread.project_id, &q.text),
        Wants::Permission { .. } => Vec::new(),
    };
    let answers = [main].into_iter().chain(always).chain(deny).chain(look);
    let buttons = buttons::from_left(answers).pt(px(8.));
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
                .child(words(thread, "Needs you", there, asks, why, expanded, p))
                .children(artifact_chip_row(store, item, &chips))
                .child(buttons),
        )
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;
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
    fn what_a_permission_is_about_stands_before_the_tools_words() {
        assert_eq!(
            permission_words("Run: ls", "execute"),
            "Run commands: ls".to_owned()
        );
        assert_eq!(
            permission_words("Edit files: a.rs", "edit"),
            "Edit files: a.rs"
        );
        assert_eq!(
            permission_words("Patch the grid", "edit"),
            "Edit files: Patch the grid"
        );
        let cut = format!("Patch{NOT_ALL}");
        assert_eq!(permission_words(&cut, "edit"), "Edit files: Patch\u{2026}");
        assert_eq!(
            permission_words("Wants to ask you", "execute"),
            "Wants to ask you"
        );
    }

    #[test]
    fn a_question_says_who_asks_what_it_is_about_and_which_one_it_is() {
        let mut question = aere_wire::Question::new("Which one?", Vec::new());
        assert_eq!(question_words(&question, usize::MAX), "Which one?");
        question.header = Some("Library".into());
        (question.position_index, question.position_count) = (0, 3);
        assert_eq!(
            question_words(&question, usize::MAX),
            "Library: Which one? (1 of 3)"
        );
        question.source = Some("docs\nserver".into());
        assert_eq!(
            question_words(&question, usize::MAX),
            "docs server (an MCP server) asks: Library: Which one? (1 of 3)"
        );
        // However long it is, the card says which one it is.
        question.text = "h\u{e9} ".repeat(1_000);
        let long = question_words(&question, 100);
        assert_eq!(long.chars().count(), 100);
        assert!(long.ends_with("\u{2026} (1 of 3)"), "{long}");
        question.text = "Which one?".into();
        // An empty name doesn't pass for the agent.
        question.source = Some(" ".into());
        question.position_index = 7;
        assert_eq!(
            question_words(&question, usize::MAX),
            "A tool (an MCP server) asks: Library: Which one?"
        );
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
    fn expanded_question_preserves_bounded_original_line_breaks() {
        let body = (1..=MOST_LINES + 3)
            .map(|n| format!("line {n}"))
            .collect::<Vec<_>>()
            .join("\n");
        let mut question = aere_wire::Question::new(body, Vec::new());
        question.text.push('\u{202e}');
        let collapsed = question_words_with_lines(&question, 500, false);
        assert!(
            !collapsed.contains('\n'),
            "collapsed summary keeps in_sight folding"
        );
        let expanded = question_words_with_lines(&question, 500, true);
        assert!(
            expanded.contains("line 1\nline 2\n") && expanded.lines().count() == MOST_LINES + 3,
            "expanded view must preserve original line breaks: {expanded:?}"
        );
        assert!(
            expanded.contains("\\u{202e}"),
            "expanded view must still escape bidi characters"
        );
        // Short questions that wrap only at narrow widths remain bounded and non-empty.
        let short = aere_wire::Question::new("Pick one option for deployment.", Vec::new());
        assert!(!question_words_with_lines(&short, 500, false).is_empty());
    }

    #[test]
    fn compact_and_expanded_questions_preserve_fenced_shell_blocks_over_twelve_lines() {
        let mut lines = vec![
            "Run **this** *script*:".to_owned(),
            "```sh".to_owned(),
            "echo `date`".to_owned(),
            "ls *foo*".to_owned(),
        ];
        for n in 1..=MOST_LINES {
            lines.push(format!("step_{n}=ok"));
        }
        lines.push("```".to_owned());
        let question = aere_wire::Question::new(lines.join("\n"), Vec::new());

        let compact = display_question_words(&question, 800, false);
        assert!(
            !compact.contains("```"),
            "fence markers stripped: {compact}"
        );
        assert!(
            !compact.contains('\n'),
            "compact folds >12 lines: {compact}"
        );
        assert!(compact.contains("Run this script:"), "{compact}");
        assert!(compact.contains("echo `date`"), "{compact}");
        assert!(compact.contains("ls *foo*"), "{compact}");

        let expanded = display_question_words(&question, 800, true);
        assert!(
            !expanded.contains("```"),
            "fence markers stripped: {expanded}"
        );
        assert!(
            expanded.contains("Run this script:\necho `date`\nls *foo*\n"),
            "{expanded}"
        );
    }

    #[test]
    fn artifact_refs_detects_only_standalone_labels() {
        let text = "Compare a1 and (a4) against a12, plus a1 again. Ignore https://x.com/a2, sha256, v1a3, /a5, a9b, and a12345.";
        assert_eq!(artifact_refs(text), vec!["a1", "a4", "a12"]);
        assert!(artifact_refs("no refs here").is_empty());
    }

    #[test]
    fn resolve_artifact_chips_filters_to_known_project_handles() {
        let p1 = loft_protocol::ProjectId("p1".into());
        let p2 = loft_protocol::ProjectId("p2".into());
        let info = |project_id: &loft_protocol::ProjectId, id: &str, handle: &str, title: &str| {
            loft_protocol::ArtifactInfo {
                id: loft_protocol::ArtifactId(id.into()),
                project_id: project_id.clone(),
                thread_id: ThreadId("t".into()),
                handle: handle.into(),
                title: title.into(),
                kind: loft_protocol::ArtifactKind::Doc,
                summary: String::new(),
                by: "t1".into(),
                agent: None,
                version: 1,
                created_at_ms: 0,
                updated_at_ms: 0,
                bytes: 0,
                saves: 1,
            }
        };
        let known = vec![
            info(&p1, "art-1", "a1", "Design spec"),
            info(&p2, "art-2", "a2", "Other project doc"),
        ];
        let chips = resolve_artifact_chips_in(&known, &p1, "See a1, a2, and a99.");
        assert_eq!(
            chips,
            vec![(
                "a1".to_owned(),
                loft_protocol::ArtifactId("art-1".into()),
                "Open artifact a1: Design spec".to_owned()
            )]
        );
    }
}
