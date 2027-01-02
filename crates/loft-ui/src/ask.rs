// Changed for Aere Agents.
//! What an agent asks of the user beyond allow/deny: questions to answer
//! (Claude's `AskUserQuestion`, Codex's `requestUserInput`, ACP's
//! `elicitation/create`) and a plan to approve (Claude's `ExitPlanMode`). The
//! open request shows as a form above the composer; once answered, the timeline
//! keeps a record of it.

mod answered;
pub(crate) mod card;
pub(crate) mod change;
pub(crate) mod permission;
mod run;
pub(crate) mod sheet;

pub(crate) use sheet::{TEXT as MOST_OF_A_LINE, points, soft_shadow};

use crate::buttons::{self};
use crate::reader::{Says as _, press};
use crate::store::{AppStore, ThreadState};
use crate::theme::Palette;
use gpui_kit::assets::IconName;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::{Disableable as _, Icon, Sizable as _, h_flex, v_flex};
use gpui_kit::{
    AnyElement, App, AppContext as _, Context, Entity, Focusable as _, FontWeight,
    InteractiveElement as _, IntoElement, ParentElement as _, Render, SharedString,
    StatefulInteractiveElement as _, Styled as _, Subscription, Window, div,
    prelude::FluentBuilder as _, px,
};
use loft_protocol::{
    CardPress, DecisionKind, HarnessId, Item, ItemBody, ItemStatus, RequestKind, RequestReply,
    RequestStatus, RuntimeRequest, SecretString, SecretTarget,
};
use run::Run;
use std::cell::Cell;
use std::rc::Rc;
use web_time::Instant;

/// Claude's tool names for these (their tool calls get a record in the
/// timeline instead of a line in a tool group).
pub(crate) const QUESTION_TOOL: &str = "AskUserQuestion";
pub(crate) const PLAN_TOOL: &str = "ExitPlanMode";

/// Whether `item` is a question to the person, and what they answered.
pub(crate) fn is_question(item: &Item) -> bool {
    matches!(&item.body, ItemBody::ToolCall { tool, .. } if tool == QUESTION_TOOL)
}

/// Whether what the person answered stands in the place of `item`, a message
/// that had the questions in it (Codex's, outside its Plan mode).
pub(crate) fn is_answered_message(model: &loft_client::model::ThreadModel, item: &Item) -> bool {
    matches!(item.body, ItemBody::AssistantMessage { .. }) && answered::is_in_place_of(model, item)
}

pub(crate) fn render_answered(
    thread: &Entity<ThreadState>,
    state: &ThreadState,
    item: &Item,
    p: &Palette,
) -> AnyElement {
    answered::row(thread, state, item, p)
}

/// A request answered through a form rather than approval buttons. (A change
/// an agent wants for its project has a card of its own.)
pub(crate) fn is_form(req: &RuntimeRequest) -> bool {
    matches!(
        req.kind,
        RequestKind::Question | RequestKind::Plan | RequestKind::Secret
    ) && !req.is_change()
}

/// A tool call shown as a question/plan record rather than a tool line.
pub(crate) fn is_record(item: &Item) -> bool {
    matches!(&item.body, ItemBody::ToolCall { tool, .. }
        if tool == QUESTION_TOOL || tool == PLAN_TOOL)
}

/// The request whose card is shown, one at a time: what holds the turn comes before what an agent asks in passing, and that before
/// what its own reviewer held back.
pub(crate) fn first_open(model: &loft_client::model::ThreadModel) -> Option<&RuntimeRequest> {
    model.open_requests().min_by_key(|request| {
        let is_held = request.is_held();
        (is_held, !is_held && request.holds_no_turn())
    })
}

/// Names the message box for the tests.
pub(crate) fn shown_as_box<E: gpui_kit::InteractiveElement>(of: E) -> E {
    #[cfg(all(test, feature = "test-support"))]
    let of = of.debug_selector(|| "message box".into());
    of
}

/// How long another machine has to show what comes after an answer.
const OPENS_AGAIN: std::time::Duration = std::time::Duration::from_secs(8);

/// Where a question of another machine stands among those that were asked with it.
#[derive(Clone)]
pub(crate) struct Among {
    pub at: usize,
    pub count: usize,
    /// They answered this one before.
    pub was_asked: bool,
    /// Its name there.
    pub request: String,
    pub goes: Goes,
}

/// Where the answer to a question of another machine goes, as far as it has to be said.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Goes {
    /// It isn't hidden, so nothing has to be said.
    Open,
    /// Hidden as it is typed, and still for the agent, whatever its words say.
    ToAgent,
    /// The same for a tool server the agent asks for.
    ToTool,
    /// That machine puts it where the first line says.
    Stored,
}

/// The open form for one question or plan request.
pub struct AskForm {
    pub(crate) request: RuntimeRequest,
    store: Entity<AppStore>,
    /// Who asks.
    agent: SharedString,
    /// The project whose coordinator's chat shows it, when it isn't the chat that asked.
    on_card_of: Option<loft_protocol::ProjectId>,
    /// On another machine the questions come one by one: this is which of them it is.
    among: Option<Among>,
    /// It stands in the chat that asked, where it has keys of its own.
    is_its_own: bool,
    /// Whose mark stands on it.
    harness: Option<HarnessId>,
    /// The questions, and what was answered.
    run: Run,
    /// The choice that ↑ ↓ and a number put the mark on.
    marked: Option<usize>,
    /// The last key that wasn't for the sheet.
    typed_at: Option<Instant>,
    /// How many questions came on the screen, and whether this one came from the sheets behind.
    came: usize,
    came_from_behind: bool,
    /// Whether the message box was empty when question N came: then it stands in the box's place.
    box_was_empty: Option<(usize, bool)>,
    rows: gpui_kit::ScrollHandle,
    /// How wide the sheet was drawn.
    width: Rc<Cell<f32>>,
    /// The typed answer, per question.
    other: Vec<Entity<InputState>>,
    /// Plan: what to change.
    feedback: Entity<InputState>,
    /// Secret: masked out-of-band value (cleared immediately on submit/cancel).
    secret_input: Entity<InputState>,
    /// Secret: inline error if host delivery failed.
    secret_error: Option<String>,
    /// Clear `secret_input` on next render when submitted via keyboard shortcut
    /// without a `Window` handle.
    clear_secret_on_render: bool,
    /// Answered; waiting for the request to close.
    sent: bool,
    /// Until it takes answers again, if it is still the one that is asked.
    opens_again: Option<gpui_kit::Task<()>>,
    /// What was written in the message box for it.
    said: Vec<String>,
    /// Keys for the form itself (`sheet.rs`).
    focus: gpui_kit::FocusHandle,
    _subs: Vec<Subscription>,
}

impl AskForm {
    /// `takes_keys`: nobody is typing somewhere else.
    pub(crate) fn new(
        request: RuntimeRequest,
        store: Entity<AppStore>,
        agent: impl Into<SharedString>,
        takes_keys: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let agent = agent.into();
        let harness = store.read(cx).known(&request.thread_id);
        let harness = harness.map(|thread| HarnessId(thread.harness));
        let run = Run::new(request.questions());
        let mut subs = Vec::new();
        let other: Vec<Entity<InputState>> =
            run.questions()
                .iter()
                .map(|q| {
                    let placeholder = if q.options.is_empty() {
                        "Type your answer…"
                    } else {
                        "Something else…"
                    };
                    let input = cx.new(|cx| {
                        InputState::new(window, cx)
                            .placeholder(placeholder)
                            .masked(q.secret)
                    });
                    subs.push(
                        cx.subscribe_in(&input, window, |this, _, event, window, cx| match event {
                            InputEvent::Change => {
                                this.ignores_key(cx);
                                cx.notify();
                            }
                            InputEvent::PressEnter { .. } if !this.ignores_key(cx) => {
                                this.press_send(window, cx)
                            }
                            InputEvent::Focus | InputEvent::Blur => cx.notify(),
                            _ => {}
                        }),
                    );
                    input
                })
                .collect();
        let feedback = cx.new(|cx| {
            InputState::new(window, cx).placeholder(format!("Tell {agent} what to change…"))
        });
        subs.push(
            cx.subscribe_in(&feedback, window, |this, input, event, _, cx| match event {
                InputEvent::Change => {
                    this.ignores_key(cx);
                    cx.notify()
                }
                // Enter sends the feedback typed.
                InputEvent::PressEnter { .. }
                    if !input.read(cx).value().trim().is_empty() && !this.ignores_key(cx) =>
                {
                    this.decide(DecisionKind::Deny, cx);
                }
                _ => {}
            }),
        );
        let secret_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Enter secret…")
                .masked(true)
        });
        subs.push(
            cx.subscribe_in(
                &secret_input,
                window,
                |this, input, event, window, cx| match event {
                    InputEvent::Change => {
                        this.ignores_key(cx);
                        if this.secret_error.is_some() {
                            this.secret_error = None;
                        }
                        cx.notify();
                    }
                    InputEvent::PressEnter { .. }
                        if !input.read(cx).value().is_empty() && !this.ignores_key(cx) =>
                    {
                        this.submit_secret(Some(window), cx);
                    }
                    _ => {}
                },
            ),
        );
        // A question takes the keys as it opens; a secret form focuses the
        // masked password field directly (on desktop). Not from under
        // somebody's hands: the rest of a sentence would answer it. Then Tab
        // brings them there.
        let focus = cx.focus_handle().tab_stop(true);
        if takes_keys && request.kind == RequestKind::Secret && !crate::theme::is_narrow(window) {
            secret_input.update(cx, |s, cx| s.focus(window, cx));
        }
        let takes_keys = takes_keys && request.kind == RequestKind::Question;
        let form = Self {
            focus,
            harness,
            run,
            marked: None,
            typed_at: None,
            came: 0,
            came_from_behind: false,
            box_was_empty: None,
            rows: gpui_kit::ScrollHandle::new(),
            width: Rc::default(),
            request,
            store,
            agent,
            on_card_of: None,
            among: None,
            is_its_own: true,
            other,
            feedback,
            secret_input,
            secret_error: None,
            clear_secret_on_render: false,
            sent: false,
            opens_again: None,
            said: Vec::new(),
            _subs: subs,
        };
        if takes_keys {
            form.take_keys(window, cx);
        }
        form
    }

    /// A question that one of the project's threads asked, on its card in the coordinator's chat. It leaves the keys where they are.
    pub(crate) fn on_card(
        project: loft_protocol::ProjectId,
        request: RuntimeRequest,
        store: Entity<AppStore>,
        thread: SharedString,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        Self {
            on_card_of: Some(project),
            is_its_own: false,
            ..Self::new(request, store, thread, false, window, cx)
        }
    }

    /// It is a question of a chat on another machine, and stands in that chat.
    pub(crate) fn stands_there(mut self, project: loft_protocol::ProjectId, among: Among) -> Self {
        self.on_card_of = Some(project);
        self.among = Some(among);
        self
    }

    /// The keyboard goes to it, where it stands in the message box's place.
    pub(crate) fn takes_keys(&self, window: &mut Window, cx: &mut Context<Self>) {
        match self.request.kind {
            RequestKind::Secret => (self.secret_input).update(cx, |s, cx| s.focus(window, cx)),
            _ => self.focus.focus(window, cx),
        }
    }

    /// What was typed and not sent, and whether the keys still go there.
    pub(crate) fn unsent(&self, window: &Window, cx: &App) -> (Option<String>, bool) {
        let field = self.other.get(self.run.at());
        // (A secret goes nowhere but to the agent.)
        let shown = field.filter(|_| self.run.question().is_some_and(|q| !q.secret));
        let typed = shown.map(|field| field.read(cx).value().to_string());
        let typed = typed.filter(|typed| !self.sent && !typed.trim().is_empty());
        let has_keys = self.focus.contains_focused(window, cx)
            || field.is_some_and(|f| f.read(cx).focus_handle(cx).contains_focused(window, cx));
        (typed, has_keys)
    }

    /// Whether what the person writes in the message box goes in here: it has
    /// several questions, or an answer they began. (With one, untouched, the
    /// engine takes the message for the answer.)
    pub(crate) fn takes_a_message(&self, cx: &App) -> bool {
        let field = self.other.get(self.run.at());
        let is_begun = self.run.is_begun()
            || field.is_some_and(|field| !field.read(cx).value().trim().is_empty());
        is_begun || self.run.count() > 1
    }

    pub(crate) fn is_sent(&self) -> bool {
        self.sent
    }

    /// They answered the question that is shown in the message box.
    pub(crate) fn say(&mut self, text: String, window: &mut Window, cx: &mut Context<Self>) {
        self.said.push(text.clone());
        self.answer_with(text, window, cx);
        cx.notify();
    }

    /// The question went away before the agent got that.
    pub(crate) fn said_in_vain(&self) -> Option<String> {
        (!self.sent && !self.said.is_empty()).then(|| self.said.join("\n\n"))
    }

    /// Answer a plan: its approval, or "keep planning" with the feedback typed.
    fn decide(&mut self, decision: DecisionKind, cx: &mut Context<Self>) {
        if self.sent || !self.request.options.contains(&decision) {
            return;
        }
        let message = self.feedback.read(cx).value().trim().to_owned();
        let is_feedback = decision == DecisionKind::Deny && !message.is_empty();
        let reply = is_feedback.then(|| RequestReply {
            answers: vec![],
            message: Some(message),
        });
        self.send(decision, reply, cx);
    }

    /// A question of another machine that is still here after a while was brought back there, by somebody at that machine or on a phone. (An
    /// answer to one that isn't asked any more is refused there.)
    fn open_again(&mut self, cx: &mut Context<Self>) {
        if self.among.is_none() {
            return;
        }
        self.opens_again = Some(cx.spawn(async move |form, cx| {
            cx.background_executor().timer(OPENS_AGAIN).await;
            _ = form.update(cx, |form, cx| {
                form.sent = false;
                cx.notify();
            });
        }));
    }

    fn send(
        &mut self,
        decision: DecisionKind,
        reply: Option<RequestReply>,
        cx: &mut Context<Self>,
    ) {
        self.sent = true;
        self.open_again(cx);
        let (thread_id, request_id) = (self.request.thread_id.clone(), self.request.id.clone());
        if let Some(project) = self.on_card_of.clone() {
            let press = self.pressed(decision);
            let form = cx.weak_entity();
            self.store.update(cx, |s, cx| {
                // The form goes, and what was typed next is for the coordinator again.
                if let Some(thread_id) = s.coordinator(&project).map(|t| t.id.clone()) {
                    cx.emit(crate::store::StoreEvent::FocusComposer { thread_id });
                }
                s.press_card(project, thread_id, request_id, press, cx, move |cx| {
                    // It wasn't taken: it can be answered again.
                    _ = form.update(cx, |form, cx| {
                        form.sent = false;
                        cx.notify();
                    });
                })
            });
        } else {
            let form = cx.weak_entity();
            let (chat, said) = (thread_id.clone(), self.said.clone());
            self.store.update(cx, |s, cx| {
                s.respond_with(
                    thread_id,
                    request_id,
                    decision,
                    reply,
                    cx,
                    move |store, cx| {
                        // It wasn't taken: it can be answered again.
                        let is_there = form.update(cx, |form, cx| {
                            form.sent = false;
                            cx.notify();
                        });
                        // Unless the question is gone.
                        if is_there.is_err() && !said.is_empty() {
                            let words = crate::store::Outgoing::new(said.join("\n\n"), Vec::new());
                            store.give_back(chat, words, cx);
                        }
                    },
                )
            });
        }
        cx.notify();
    }

    /// What the card's one question gets for an answer.
    fn pressed(&self, decision: DecisionKind) -> CardPress {
        if decision != DecisionKind::AllowOnce {
            return CardPress::Skip;
        }
        match self.run.first_given() {
            (picked, None) => CardPress::Choices { picked },
            // Own words, after what was picked with them.
            (_, Some(text)) => CardPress::Words { text },
        }
    }

    fn submit_secret(&mut self, window: Option<&mut Window>, cx: &mut Context<Self>) {
        if self.sent {
            return;
        }
        let raw = self.secret_input.read(cx).value().to_string();
        if raw.is_empty() {
            return;
        }
        // Wipe the masked input immediately so the secret doesn't linger in UI state.
        if let Some(window) = window {
            self.secret_input
                .update(cx, |s, cx| s.set_value("", window, cx));
        } else {
            self.clear_secret_on_render = true;
        }
        self.sent = true;
        self.secret_error = None;
        let (thread_id, request_id) = (self.request.thread_id.clone(), self.request.id.clone());
        let weak = cx.entity().downgrade();
        self.store.update(cx, |s, cx| {
            s.submit_secret(
                thread_id,
                request_id,
                Some(SecretString::new(raw)),
                cx,
                move |res, cx| {
                    if let Err(err) = res {
                        let _ = weak.update(cx, |this, cx| {
                            this.sent = false;
                            this.secret_error = Some(err);
                            cx.notify();
                        });
                    }
                },
            );
        });
        cx.notify();
    }

    fn cancel_secret(&mut self, window: Option<&mut Window>, cx: &mut Context<Self>) {
        if self.sent {
            return;
        }
        if let Some(window) = window {
            self.secret_input
                .update(cx, |s, cx| s.set_value("", window, cx));
        } else {
            self.clear_secret_on_render = true;
        }
        self.sent = true;
        self.secret_error = None;
        let (thread_id, request_id) = (self.request.thread_id.clone(), self.request.id.clone());
        let weak = cx.entity().downgrade();
        self.store.update(cx, |s, cx| {
            s.submit_secret(thread_id, request_id, None, cx, move |res, cx| {
                if let Err(err) = res {
                    let _ = weak.update(cx, |this, cx| {
                        this.sent = false;
                        this.secret_error = Some(err);
                        cx.notify();
                    });
                }
            });
        });
        cx.notify();
    }

    /// This key was meant for what had the keys before the form came.
    fn ignores_key(&self, cx: &App) -> bool {
        let cards = self.store.read(cx).requests_just_came.clone();
        let now = cx.background_executor().now();
        cards.borrow_mut().ignores_key(&self.seen_as(), now)
    }

    fn render_plan(
        &mut self,
        p: &Palette,
        window: gpui_kit::Pixels,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let is_low = sheet::is_low(window);
        // What the answers and the message box leave.
        let rest = px(if is_low { 230. } else { 400. });
        let tall = (window - rest).min(window * 0.6).max(px(100.));
        let id = self.request.id.clone();
        let plan = self.request.plan().unwrap_or_default().to_owned();
        let headline = format!("{} made a plan. Go ahead with it?", self.agent);
        let headline = div()
            .id("made a plan")
            .heads(headline.clone(), 2)
            .text_size(sheet::points(15.))
            .font_weight(FontWeight::SEMIBOLD)
            .child(headline);
        // All of it, scrolling where the window is too low.
        let body = div()
            .id(SharedString::from(format!("plan-{id}")))
            .max_h(tall)
            .overflow_y_scroll()
            .relative()
            .children(crate::reader::words(
                "plan-said",
                None,
                &plan,
                std::sync::Arc::new(|url, _, cx| crate::file_links::open_outside(url, cx)),
            ))
            .child(
                crate::items::code_blocks(
                    crate::text::markdown(SharedString::from(format!("plan-md-{id}")), plan),
                    p,
                )
                .selectable(true),
            );
        let feedback = !self.feedback.read(cx).value().trim().is_empty();
        let answers = self.request.options.iter().copied().enumerate();
        let answers = answers.map(|(at, decision)| {
            let label = match decision {
                DecisionKind::AllowOnce => "Approve",
                DecisionKind::AllowSession => "Approve & accept edits",
                DecisionKind::Deny if feedback => "Send feedback",
                DecisionKind::Deny => "Keep planning",
                DecisionKind::DenyAndStop => "Discard",
            };
            let row = sheet::answer(format!("{id}-{decision:?}"), at + 1, label, !self.sent, p);
            #[cfg(all(test, feature = "test-support"))]
            let row = row.debug_selector(|| format!("{decision:?}"));
            row.on_click(cx.listener(move |this, e, _, cx| {
                if !this.sent && !crate::just_came::ignores(&this.store, &this.request.id, e, cx) {
                    this.decide(decision, cx)
                }
            }))
        });
        let answers = sheet::answers(answers.collect(), is_low);
        v_flex()
            .relative()
            .px(px(16.))
            .py(px(14.))
            .gap(px(10.))
            .child(sheet::paper(p).shadow(sheet::soft_shadow(p.dark)))
            .child(headline)
            .child(body)
            .child(
                div()
                    .relative()
                    .child(Input::new(&self.feedback).appearance(false).small())
                    .children(press::field()),
            )
            .child(answers)
            .into_any_element()
    }

    fn render_secret(&mut self, p: &Palette, narrow: bool, cx: &mut Context<Self>) -> AnyElement {
        let id = self.request.id.clone();
        let prompt = self.request.secret_prompt();
        let label = prompt
            .as_ref()
            .map(|s| s.label.clone())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| self.request.title.clone());
        let reason = prompt
            .as_ref()
            .map(|s| crate::text::strip_inline_markdown(&s.reason))
            .unwrap_or_default();

        // Describe the exact verified destination on the host machine.
        let (dest_headline, dest_detail, env_badge) = match prompt.as_ref() {
            Some(s) => match &s.target {
                SecretTarget::EphemeralFile { ttl_seconds } => (
                    format!(
                        "Temporary private file (auto-deleted after {})",
                        format_ttl(*ttl_seconds)
                    ),
                    if s.resolved_path.is_empty() {
                        "Private runtime directory on host".to_owned()
                    } else {
                        format!("{}/secret-<one-time>", s.resolved_path)
                    },
                    None,
                ),
                SecretTarget::File { append_newline, .. } => (
                    if *append_newline {
                        "Local file on host (restricted permissions, with trailing newline)"
                            .to_owned()
                    } else {
                        "Local file on host (restricted permissions)".to_owned()
                    },
                    s.resolved_path.clone(),
                    None,
                ),
                SecretTarget::EnvFile { env_key, .. } => (
                    "Environment variable in local file on host".to_owned(),
                    s.resolved_path.clone(),
                    Some(env_key.clone()),
                ),
            },
            None => ("Local host destination".to_owned(), String::new(), None),
        };

        let top = h_flex()
            .justify_between()
            .items_center()
            .flex_wrap()
            .gap_1p5()
            .child(
                h_flex()
                    .gap_1p5()
                    .items_center()
                    .min_w_0()
                    .child(
                        div()
                            .flex_none()
                            .text_color(p.accent)
                            .child(Icon::new(IconName::ShieldCheck).xsmall()),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(p.muted_foreground)
                            .child(format!("{} requests a secret", self.agent)),
                    ),
            )
            .child(
                div()
                    .px_1p5()
                    .py(px(1.))
                    .rounded(px(4.))
                    .bg(p.accent_soft)
                    .text_color(p.accent)
                    .text_xs()
                    .child("Out-of-band"),
            );

        let heading = v_flex()
            .px_0p5()
            .gap_1()
            .w_full()
            .min_w_0()
            .child(
                div()
                    .w_full()
                    .min_w_0()
                    .text_sm()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(p.foreground)
                    .child(crate::reader::line("secret", label)),
            )
            .when(!reason.is_empty(), |d| {
                d.child(
                    div()
                        .w_full()
                        .min_w_0()
                        .text_xs()
                        .text_color(p.muted_foreground)
                        .child(crate::reader::line("why", reason)),
                )
            });

        let target_box = v_flex()
            .gap_1()
            .p_2()
            .rounded(px(8.))
            .border_1()
            .border_color(p.border)
            .bg(p.muted)
            .w_full()
            .min_w_0()
            .child(
                h_flex()
                    .gap_1p5()
                    .items_center()
                    .flex_wrap()
                    .child(
                        div()
                            .text_xs()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(p.foreground)
                            .child(crate::reader::line("goes to", dest_headline)),
                    )
                    .when_some(env_badge, |d, key| {
                        d.child(
                            div()
                                .px_1p5()
                                .py(px(1.))
                                .rounded(px(4.))
                                .bg(p.elevated)
                                .border_1()
                                .border_color(p.border)
                                .font_family(p.mono.clone())
                                .text_xs()
                                .text_color(p.accent)
                                .child(crate::reader::line("variable", key)),
                        )
                    }),
            )
            .when(!dest_detail.is_empty(), |d| {
                d.child(
                    div()
                        .w_full()
                        .min_w_0()
                        .font_family(p.mono.clone())
                        .text_xs()
                        .text_color(p.muted_foreground)
                        .child(crate::reader::line("path", dest_detail)),
                )
            })
            .child(
                div()
                    .w_full()
                    .min_w_0()
                    .text_xs()
                    .text_color(p.faint_foreground)
                    .child(crate::reader::text(
                        "Delivered directly on the host machine — never saved to chat history, \
                         logs, or sent to the AI model.",
                    )),
            );

        let has_value = !self.secret_input.read(cx).value().is_empty();
        let input_row = div()
            .w_full()
            .min_w_0()
            .relative()
            .child(Input::new(&self.secret_input).mask_toggle())
            .children(press::field());

        let submit_label = if narrow {
            "Submit secret".to_owned()
        } else {
            let keys = crate::keymap::display("secondary-enter");
            format!("Submit secret  {keys}")
        };
        let footer = h_flex()
            .pt_1()
            .justify_end()
            .items_center()
            .flex_wrap()
            .gap(px(buttons::GAP))
            .child(press::answers(
                buttons::soft(SharedString::from(format!("{id}-secret-cancel")))
                    .label("Cancel")
                    .disabled(self.sent)
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.cancel_secret(Some(window), cx);
                    })),
            ))
            .child(press::answers(
                buttons::main(SharedString::from(format!("{id}-secret-submit")))
                    .label(submit_label)
                    .accessibility_label("Submit secret")
                    .disabled(!has_value || self.sent)
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.submit_secret(Some(window), cx);
                    })),
            ));

        shell(p, "secret", &id)
            .gap_2()
            .child(top)
            .child(heading)
            .child(target_box)
            .child(input_row)
            .when_some(self.secret_error.clone(), |d, err| {
                d.child(
                    div()
                        .px_2()
                        .py_1()
                        .rounded(px(6.))
                        .bg(p.danger_soft)
                        .text_xs()
                        .text_color(p.danger)
                        .child(err),
                )
            })
            .child(footer)
            .into_any_element()
    }
}

impl Render for AskForm {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.clear_secret_on_render {
            self.clear_secret_on_render = false;
            self.secret_input
                .update(cx, |s, cx| s.set_value("", window, cx));
        }
        let p = Palette::of(cx);
        let narrow = crate::theme::is_narrow(window);
        // (In a low window the header, the message box and the card's own foot keep their room.)
        let height = window.viewport_size().height;
        let tall = (height * 0.6)
            .max(px(300.))
            .min((height - px(300.)).max(px(120.)));
        let body = match self.request.kind {
            RequestKind::Plan => self.render_plan(&p, window.viewport_size().height, cx),
            RequestKind::Secret => self.render_secret(&p, narrow, cx),
            _ => self.render_question(tall, &p, window, cx),
        };
        div()
            .relative()
            // (The keys are for the chat's own.)
            .when(self.is_its_own, |d| {
                d.track_focus(&self.focus).on_action(cx.listener(
                    |this, _: &crate::workspace::ApproveOnce, window, cx| {
                        if this.ignores_key(cx) {
                            return;
                        }
                        match this.request.kind {
                            RequestKind::Question => this.press_send(window, cx),
                            RequestKind::Secret => this.submit_secret(Some(window), cx),
                            // No key says yes.
                            _ => {}
                        }
                    },
                ))
            })
            .child(crate::just_came::guard(&self.store, &self.seen_as(), cx))
            .on_key_down(cx.listener(|this, e: &gpui_kit::KeyDownEvent, window, cx| {
                // Only when the form itself is focused, not a field in it.
                let m = &e.keystroke.modifiers;
                if this.request.kind == RequestKind::Question
                    && this.focus.is_focused(window)
                    && !(m.platform || m.control || m.alt)
                    // (One that came too soon does nothing at all, further out neither.)
                    && (this.ignores_key(cx) || this.on_key(e, window, cx))
                {
                    cx.stop_propagation();
                }
            }))
            .child(body)
    }
}

/// The card around a form, in the composer's style.
fn shell(
    p: &Palette,
    kind: &str,
    id: &loft_protocol::RequestId,
) -> gpui_kit::Stateful<gpui_kit::Div> {
    v_flex()
        .id(SharedString::from(format!("{kind}-card-{id}")))
        .relative()
        .p(px(14.))
        .child(crate::ink::sheet(p.red, p))
}

/// The timeline's record of a question or plan tool call: what was asked
/// and answered, or the plan and what became of it.
pub(crate) fn render_record(
    thread: &Entity<ThreadState>,
    state: &ThreadState,
    item: &Item,
    p: &Palette,
) -> AnyElement {
    let ItemBody::ToolCall { tool, input, .. } = &item.body else {
        return div().into_any_element();
    };
    let request = state
        .model
        .as_ref()
        .and_then(|m| m.request_for_item(&item.id));
    let open = request.is_some_and(|r| r.status == RequestStatus::Open);
    let declined = item.status == ItemStatus::Declined
        || request.is_some_and(|r| {
            matches!(
                r.decision,
                Some(DecisionKind::Deny | DecisionKind::DenyAndStop)
            )
        });
    let fold_key = loft_protocol::ItemId(format!("fold:{}", item.id.0));
    let unfolded = state.is_expanded(&fold_key, false);
    let toggle = {
        let thread = thread.clone();
        let key = fold_key.clone();
        move |_: &gpui_kit::ClickEvent, _: &mut Window, cx: &mut App| {
            thread.update(cx, |t, cx| t.toggle(key.clone(), false, cx));
        }
    };

    if tool == PLAN_TOOL {
        let plan = input
            .get("plan")
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .to_owned();
        let (status, color) = if open {
            ("Waiting for your approval", p.warning)
        } else if declined {
            ("Sent back", p.muted_foreground)
        } else if item.status == ItemStatus::InProgress && request.is_none() {
            ("Proposed", p.muted_foreground)
        } else {
            ("Approved", p.success)
        };
        let feedback = request
            .and_then(|r| r.reply.as_ref())
            .and_then(|r| r.message.clone());
        return v_flex()
            .gap_2()
            .p_3()
            .rounded(px(12.))
            .border_1()
            .border_color(p.border)
            .bg(p.elevated)
            .child(
                h_flex()
                    .id(SharedString::from(format!("plan-rec-{}", item.id)))
                    .unfolds(format!("Plan, {status}"), unfolded)
                    .gap_2()
                    .items_center()
                    .cursor_pointer()
                    .child(
                        div()
                            .text_color(p.accent)
                            .child(Icon::new(IconName::ListChecks).small()),
                    )
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_sm()
                            .child("Plan"),
                    )
                    .child(div().text_xs().text_color(color).child(status))
                    .child(div().flex_1())
                    .child(
                        div().text_color(p.muted_foreground).child(
                            Icon::new(if unfolded {
                                IconName::ChevronUp
                            } else {
                                IconName::ChevronDown
                            })
                            .xsmall(),
                        ),
                    )
                    .on_click(toggle),
            )
            .when(!unfolded, |d| {
                let preview = crate::text::plain_summary(&plan, 200);
                d.children((!preview.is_empty()).then(|| {
                    div()
                        .text_sm()
                        .text_color(p.muted_foreground)
                        .truncate()
                        .child(preview)
                }))
            })
            .when(unfolded, |d| {
                d.child(
                    crate::items::code_blocks(
                        crate::text::markdown(
                            SharedString::from(format!("plan-rec-md-{}", item.id)),
                            plan,
                        ),
                        p,
                    )
                    .selectable(true),
                )
            })
            .when_some(feedback, |d, f| {
                d.child(
                    h_flex()
                        .gap_1p5()
                        .text_xs()
                        .text_color(p.muted_foreground)
                        .child(Icon::new(IconName::CornerDownRight).xsmall())
                        .child(format!("You said: {f}")),
                )
            })
            .into_any_element();
    }

    answered::row(thread, state, item, p)
}

/// Human-friendly TTL duration for ephemeral secret files (e.g. `5m`, `30s`, `1h`).
fn format_ttl(seconds: u64) -> String {
    if seconds >= 3600 && seconds.is_multiple_of(3600) {
        let h = seconds / 3600;
        format!("{h} hr")
    } else if seconds >= 60 && seconds.is_multiple_of(60) {
        let m = seconds / 60;
        format!("{m} min")
    } else if seconds >= 60 {
        format!("{} min {} sec", seconds / 60, seconds % 60)
    } else {
        format!("{seconds} sec")
    }
}

/// The answer to `question` in Claude's `AskUserQuestion` result text
/// (`"question"="answer"`).
fn answer_in_output(output: &str, question: &str) -> Option<String> {
    let key = format!("\"{question}\"=\"");
    let at = output.find(&key)? + key.len();
    let rest = &output[at..];
    Some(rest[..rest.find('"')?].to_owned())
}

#[cfg(test)]
mod tests {
    #[test]
    fn answers_are_read_from_claude_results() {
        let out = r#"User has answered your questions: "Which DB?"="SQLite", "Extras?"="Tests, Docs". You can now continue."#;
        assert_eq!(
            super::answer_in_output(out, "Extras?").as_deref(),
            Some("Tests, Docs")
        );
        assert_eq!(super::answer_in_output(out, "Nope?"), None);
    }

    #[test]
    fn format_ttl_reads_clearly() {
        assert_eq!(super::format_ttl(30), "30 sec");
        assert_eq!(super::format_ttl(300), "5 min");
        assert_eq!(super::format_ttl(90), "1 min 30 sec");
        assert_eq!(super::format_ttl(3600), "1 hr");
    }
}
