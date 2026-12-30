// Changed for Aere Agents: new here.
//! What an agent wants to change about its project (`docs/project-changes.md`), on a card over the message box: all of what a yes does, and a
//! hidden field for each key that a tool needs. This card is the only way to say yes to it. It never takes the keyboard by itself: only Return in
//! a field that the person typed into says yes, and no other key does.

use super::sheet::{paper, points, soft_shadow};
use crate::buttons;
use crate::command_text::{shown, words, words_on_a_line};
use crate::reader::{self, Says as _, press};
use crate::store::AppStore;
use crate::theme::Palette;
use aere_wire::{AskedChange, SKIP};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::scroll::{Scrollbar, ScrollbarMode};
use gpui_kit::component::{Disableable as _, v_flex};
use gpui_kit::{
    AnyElement, AppContext as _, Context, Div, Entity, FontWeight, InteractiveElement as _,
    IntoElement, ParentElement as _, Render, ScrollHandle, SharedString,
    StatefulInteractiveElement as _, Styled as _, StyledText, Subscription, Task, TextRun, Window,
    div, prelude::FluentBuilder as _, px, relative,
};
use loft_protocol::project_change::{Line, LineKind};
use loft_protocol::{MachineAct, ProjectChange, RequestId, RuntimeRequest, SecretString, ThreadId};
use std::collections::BTreeMap;

/// The longest name that can stand in a sentence. The engine takes none that is longer.
const NAME: usize = 200;
/// Why it couldn't be done, at the longest.
const WHY: usize = 600;

/// Where the answer goes.
pub(crate) enum Way {
    Here(ThreadId),
    There {
        machine: String,
        /// What the person calls it.
        called: String,
        chat: String,
        /// The request's name there.
        request: String,
    },
}

struct Key {
    name: String,
    field: Entity<InputState>,
}

pub(crate) struct ChangeCard {
    store: Entity<AppStore>,
    /// As [`crate::just_came`] knows it.
    id: RequestId,
    way: Way,
    /// `None`: not all of it can be shown here, so that there is only the no.
    change: Option<ProjectChange>,
    parts: Vec<Part>,
    keys: Vec<Key>,
    /// Answered; until it goes, or that wasn't taken.
    is_sent: bool,
    problem: Option<SharedString>,
    scroll: ScrollHandle,
    /// Until it takes answers again, if it still stands there.
    opens_again: Option<Task<()>>,
    _subs: Vec<Subscription>,
}

/// What a yes does, one under the other.
enum Part {
    /// A command or an address.
    Target(SharedString),
    Words(SharedString),
    Quiet(SharedString),
    /// Lines of the instructions that go, stay or come together.
    Lines(LineKind, SharedString),
    Model {
        title: SharedString,
        old: SharedString,
        new: SharedString,
    },
}

impl Part {
    /// For a screen reader, which knows no colours and no line through what goes.
    fn said(&self) -> String {
        match self {
            Part::Target(words) | Part::Words(words) | Part::Quiet(words) => words.to_string(),
            Part::Lines(LineKind::Same, lines) => format!("Stays: {lines}"),
            Part::Lines(LineKind::Gone, lines) => format!("Goes: {lines}"),
            Part::Lines(LineKind::New, lines) => format!("New: {lines}"),
            Part::Model { title, old, new } => format!("{title}: {new} instead of {old}"),
        }
    }
}

/// Lines beside each other of which all go, stay or come are one text: there can be thousands.
fn in_runs(lines: &[Line]) -> Vec<Part> {
    let runs = lines.chunk_by(|a, b| a.kind == b.kind);
    let runs = runs.map(|run| {
        let sign = match run[0].kind {
            LineKind::Same => "",
            LineKind::Gone => "\u{2212} ",
            LineKind::New => "+ ",
        };
        let lines = run
            .iter()
            .map(|line| format!("{sign}{}", words(&line.text)));
        Part::Lines(run[0].kind, lines.collect::<Vec<_>>().join("\n").into())
    });
    runs.collect()
}

fn parts(change: &ProjectChange, runs_on: &str) -> Vec<Part> {
    let mut parts = Vec::new();
    if let Some(tool) = &change.tool {
        parts.push(Part::Target(shown(&tool.target).into()));
        if tool.is_program {
            parts.push(Part::Quiet(
                format!("A program that runs on {runs_on}").into(),
            ));
        }
    }
    if let Some(skill) = &change.skill {
        parts.push(Part::Words(words(&skill.summary).into()));
        parts.push(Part::Quiet(words(&skill.text).into()));
    }
    if let Some(instructions) = &change.instructions {
        parts.push(Part::Quiet("Instructions".into()));
        parts.extend(in_runs(&instructions.short_lines()));
    }
    parts.extend(change.models.iter().map(|model| Part::Model {
        title: model.title().into(),
        old: words_on_a_line(&model.old, NAME).into(),
        new: words_on_a_line(&model.new, NAME).into(),
    }));
    parts
}

#[cfg(all(test, feature = "test-support"))]
pub(crate) fn shown_words(change: &ProjectChange, runs_on: &str) -> Vec<String> {
    let words = |part| match part {
        Part::Target(words) | Part::Words(words) | Part::Quiet(words) | Part::Lines(_, words) => {
            words.to_string()
        }
        Part::Model { title, old, new } => format!("{title} {old} \u{2192} {new}"),
    };
    parts(change, runs_on).into_iter().map(words).collect()
}

/// What another machine's agent asks, as this app knows it. `None`: this app doesn't know all of it, or can't show it, and nobody says yes to
/// what they can't see.
pub(crate) fn read(asked: &AskedChange) -> Option<ProjectChange> {
    let json = serde_json::to_value(asked).ok()?;
    let change: ProjectChange = serde_json::from_value(json).ok()?;
    (!change.is_empty() && has_short_names(&change)).then_some(change)
}

fn has_short_names(change: &ProjectChange) -> bool {
    let models = change.models.iter();
    let names = std::iter::once(&*change.project)
        .chain(change.added())
        .chain(change.keys().iter().map(String::as_str))
        .chain(models.flat_map(|model| [&*model.old, &*model.new]));
    let is_name = |name: &str| !name.trim().is_empty() && name.chars().count() <= NAME;
    names.into_iter().all(is_name)
}

impl ChangeCard {
    pub fn new(
        id: RequestId,
        change: Option<ProjectChange>,
        way: Way,
        store: Entity<AppStore>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let names = change.iter().flat_map(|change| {
            let names = change.keys().iter();
            names.map(|name| (name.clone(), change.hint(name)))
        });
        let mut subs = Vec::new();
        let mut keys: Vec<Key> = Vec::new();
        for (name, hint) in names {
            let field = cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder(words_on_a_line(&hint, 2 * NAME))
                    .masked(true)
            });
            subs.push(cx.subscribe_in(&field, window, Self::typed));
            keys.push(Key { name, field });
        }
        let runs_on = match &way {
            Way::Here(_) if store.read(cx).is_elsewhere() => "the computer Aere works on",
            Way::Here(_) => "this computer",
            Way::There { called, .. } => called,
        };
        let parts = change.as_ref().map(|change| parts(change, runs_on));
        Self {
            parts: parts.unwrap_or_default(),
            store,
            id,
            way,
            change,
            keys,
            is_sent: false,
            problem: None,
            scroll: ScrollHandle::new(),
            opens_again: None,
            _subs: subs,
        }
    }

    /// For a request of this engine's.
    pub fn here(
        request: &RuntimeRequest,
        store: Entity<AppStore>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let way = Way::Here(request.thread_id.clone());
        Self::new(request.id.clone(), request.change(), way, store, window, cx)
    }

    /// Whether the keyboard is in one of its fields.
    pub fn has_keys(&self, window: &Window, cx: &gpui_kit::App) -> bool {
        self.keys.iter().any(|key| {
            let focus = gpui_kit::Focusable::focus_handle(key.field.read(cx), cx);
            focus.contains_focused(window, cx)
        })
    }

    fn typed(
        &mut self,
        _: &Entity<InputState>,
        event: &InputEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            InputEvent::Change => cx.notify(),
            InputEvent::PressEnter { .. } if !self.ignores_key(cx) => {
                let empty = self
                    .keys
                    .iter()
                    .find(|key| value(&key.field, cx).is_empty());
                match empty {
                    Some(key) => {
                        (key.field.clone()).update(cx, |field, cx| field.focus(window, cx))
                    }
                    None => self.says_yes(cx),
                }
            }
            _ => {}
        }
    }

    fn ignores_key(&self, cx: &gpui_kit::App) -> bool {
        let cards = self.store.read(cx).requests_just_came.clone();
        let now = cx.background_executor().now();
        cards.borrow_mut().ignores_key(&self.id, now)
    }

    fn can_say_yes(&self, cx: &gpui_kit::App) -> bool {
        let is_typed = |key: &Key| !value(&key.field, cx).is_empty();
        self.change.is_some() && !self.is_sent && self.keys.iter().all(is_typed)
    }

    fn says_yes(&mut self, cx: &mut Context<Self>) {
        if !self.can_say_yes(cx) {
            return;
        }
        let keys = self.keys.iter().map(|key| {
            let value = value(&key.field, cx);
            (key.name.clone(), SecretString::new(value))
        });
        let keys: BTreeMap<_, _> = keys.collect();
        let request = self.id.clone();
        self.sends(cx, |way, store, cx, told| match way {
            Way::Here(thread) => store.allow_change(thread.clone(), request, keys, cx, told),
            Way::There {
                machine,
                chat,
                request,
                ..
            } => {
                let act = MachineAct::Approve {
                    chat: chat.clone(),
                    request: request.clone(),
                    keys,
                };
                store.act_there(machine, act, cx, |_, result, cx| {
                    told(result.map(|_| ()), cx)
                });
            }
        });
    }

    fn says_no(&mut self, cx: &mut Context<Self>) {
        if self.is_sent {
            return;
        }
        let request = self.id.clone();
        self.sends(cx, |way, store, cx, told| match way {
            Way::Here(thread) => {
                store.deny_change(thread.clone(), request, cx, told);
            }
            Way::There {
                machine,
                chat,
                request,
                ..
            } => {
                let act = MachineAct::Answer {
                    chat: chat.clone(),
                    request: request.clone(),
                    option: Some(SKIP.into()),
                    words: None,
                };
                store.act_there(machine, act, cx, |_, result, cx| {
                    told(result.map(|_| ()), cx)
                });
            }
        });
    }

    fn sends(
        &mut self,
        cx: &mut Context<Self>,
        sends: impl FnOnce(&Way, &mut AppStore, &mut Context<AppStore>, Told),
    ) {
        self.is_sent = true;
        self.problem = None;
        let card = cx.weak_entity();
        let told: Told = Box::new(move |result, cx| {
            // (What goes on in the store ends first.)
            cx.defer(move |cx| {
                _ = card.update(cx, |card, cx| card.hears(result, cx));
            });
        });
        let way = &self.way;
        self.store.update(cx, |store, cx| {
            let now = cx.background_executor().now();
            store.requests_just_came.borrow_mut().start_over(now);
            sends(way, store, cx, told);
        });
        cx.notify();
    }

    fn hears(&mut self, result: Result<(), String>, cx: &mut Context<Self>) {
        match result {
            // It goes with what comes next from there. If it doesn't, somebody brought it back.
            Ok(()) if matches!(self.way, Way::There { .. }) => {
                self.opens_again = Some(cx.spawn(async move |card, cx| {
                    cx.background_executor().timer(super::OPENS_AGAIN).await;
                    _ = card.update(cx, |card, cx| {
                        card.is_sent = false;
                        cx.notify();
                    });
                }));
            }
            Ok(()) => {}
            Err(why) => {
                self.is_sent = false;
                self.problem = Some(words_on_a_line(&why, WHY).into());
            }
        }
        cx.notify();
    }

    fn part(&self, at: usize, part: &Part, window: &Window, p: &Palette) -> AnyElement {
        let gap = if at == 0 { 0. } else { 7. };
        let of = |size: f32| {
            div()
                .w_full()
                .min_w_0()
                .mt(px(gap))
                .text_size(points(size))
                .line_height(relative(1.4))
        };
        let said = match reader::is_on(window) {
            true => reader::long(&part.said()),
            false => "".into(),
        };
        let of: Div = match part {
            Part::Target(target) => of(12.5).font_family(p.mono.clone()).child(target.clone()),
            Part::Words(words) => of(14.).child(words.clone()),
            Part::Quiet(words) => (of(13.).text_color(p.muted_foreground)).child(words.clone()),
            Part::Lines(kind, lines) => {
                let lines = of(13.5).mt(px(3.)).child(lines.clone());
                match kind {
                    LineKind::Same => lines.text_color(p.muted_foreground),
                    LineKind::Gone => lines.text_color(p.red).line_through(),
                    LineKind::New => lines.font_weight(FontWeight::SEMIBOLD),
                }
            }
            Part::Model { title, old, new } => {
                let plain = window.text_style().to_run(0);
                let quiet = TextRun {
                    color: p.muted_foreground,
                    ..plain.clone()
                };
                let gone = TextRun {
                    color: p.red,
                    strikethrough: Some(gpui_kit::StrikethroughStyle {
                        thickness: px(1.),
                        color: Some(p.red),
                    }),
                    ..plain.clone()
                };
                let mut comes = TextRun {
                    color: p.foreground,
                    ..plain
                };
                comes.font.weight = FontWeight::SEMIBOLD;
                let pieces = [
                    (format!("{title} "), quiet.clone()),
                    (old.to_string(), gone),
                    ("  \u{2192}  ".into(), quiet),
                    (new.to_string(), comes),
                ];
                let text: String = pieces.iter().map(|(text, _)| text.as_str()).collect();
                let runs = pieces.into_iter().map(|(text, run)| TextRun {
                    len: text.len(),
                    ..run
                });
                of(14.).child(StyledText::new(text).with_runs(runs.collect()))
            }
        };
        of.id(("part", at)).reads(said).into_any_element()
    }
}

/// How it went goes to the card.
pub(crate) type Told = Box<dyn FnOnce(Result<(), String>, &mut Context<AppStore>)>;

fn value(field: &Entity<InputState>, cx: &gpui_kit::App) -> String {
    field.read(cx).value().trim().to_owned()
}

impl Render for ChangeCard {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = Palette::of(cx);
        let (question, yes, no) = match &self.change {
            Some(change) => (
                words_on_a_line(&change.question(), 3 * NAME),
                Some(change.yes()),
                change.no(),
            ),
            None => (
                "Change the project?".to_owned(),
                None,
                "Don\u{2019}t change",
            ),
        };
        let parts = self.parts.iter().enumerate();
        let parts: Vec<_> = parts
            .map(|(at, part)| self.part(at, part, window, &p))
            .collect();
        let fields = self.keys.iter().enumerate().map(|(at, key)| {
            let field = Input::new(&key.field).disabled(self.is_sent);
            (div().relative().mt(px(10.)))
                .id(("key", at))
                .holds(key.name.clone())
                .debug_selector(move || format!("change key {at}"))
                .child(field)
                .children(press::field())
        });
        let fields: Vec<_> = fields.collect();
        // What it takes to say yes to something is said where it can be done.
        let elsewhere = self.change.is_none().then(|| match &self.way {
            Way::There { called, .. } => {
                format!("Not all of it can be shown here. Allow it on {called}.")
            }
            Way::Here(_) => "Another version of Aere asked for this.".into(),
        });
        let no = buttons::soft("change-no")
            .label(no)
            .tab_stop(false)
            .disabled(self.is_sent)
            .debug_selector(|| "change no".into())
            .on_click(cx.listener(|this, e, _, cx| {
                if !crate::just_came::ignores(&this.store, &this.id, e, cx) {
                    this.says_no(cx);
                }
            }));
        let yes = yes.map(|yes| {
            buttons::main("change-yes")
                .label(yes)
                .tab_stop(false)
                .disabled(!self.can_say_yes(cx))
                .debug_selector(|| "change yes".into())
                .on_click(cx.listener(|this, e, _, cx| {
                    if !crate::just_came::ignores(&this.store, &this.id, e, cx) {
                        this.says_yes(cx);
                    }
                }))
        });
        let more = self.scroll.max_offset().y > px(0.);
        let body = div()
            .relative()
            .child(
                v_flex()
                    .id("change-parts")
                    .debug_selector(|| "change parts".into())
                    .max_h(window.viewport_size().height * 0.4)
                    .overflow_y_scroll()
                    .track_scroll(&self.scroll)
                    // (Clear of the bar.)
                    .when(more, |d| d.pr(px(14.)))
                    .children(parts)
                    .children(fields)
                    .children(elsewhere.map(|words| reader::text(words).text_size(points(14.)))),
            )
            // Always in sight where there is more than shows: what is cut off may be the part that matters.
            .child(
                (div().absolute().inset_0())
                    .child(Scrollbar::vertical(&self.scroll).mode(ScrollbarMode::Always)),
            );
        div()
            .relative()
            .debug_selector(|| "change card".into())
            .child(paper(&p).shadow(soft_shadow(p.dark)))
            .child(crate::just_came::guard(&self.store, &self.id, cx))
            .child(
                v_flex()
                    .relative()
                    .px(px(16.))
                    .py(px(14.))
                    .gap(px(10.))
                    .child(
                        div()
                            .id("question")
                            .heads(question.clone(), 2)
                            .text_size(points(16.))
                            .line_height(relative(1.3))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(question),
                    )
                    .child(body)
                    .children(self.problem.clone().map(|why| {
                        div()
                            .id("problem")
                            .reads(why.clone())
                            .child(reader::tells("told", why.clone(), true))
                            .debug_selector(|| "change problem".into())
                            .text_size(points(13.))
                            .text_color(p.danger)
                            .child(why)
                    }))
                    .child(
                        buttons::row(
                            None::<AnyElement>,
                            [no.into_any_element()]
                                .into_iter()
                                .chain(yes.map(IntoElement::into_any_element)),
                        )
                        .pt(px(2.)),
                    ),
            )
    }
}
