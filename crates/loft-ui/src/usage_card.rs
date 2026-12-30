// Changed for Aere Agents: new here.
//! What a chat used, as its agent says it: how full the context is, the tokens of the last reply or of the whole chat and what they
//! went to, what was spent, and the account's last days. What an agent doesn't report isn't there.

use crate::buttons::{self, Fits as _};
use crate::info_cards::Limit;
use crate::ink;
use crate::plan_limits::{LIMIT_AGENTS, SIGN_IN_TO_OPENCODE, limit_agent_available};
use crate::press::ClaimsPress as _;
use crate::reader::Says as _;
use crate::store::AppStore;
use crate::theme::{self, Palette};
use crate::workspace::Slide;
use aere_ink::Corners;
use gpui_kit::assets::IconName;
use gpui_kit::component::popover::PopoverState;
use gpui_kit::component::{Disableable as _, Icon, Sizable as _, h_flex, v_flex};
use gpui_kit::{
    AnyElement, App, Context, Entity, FontWeight, Hsla, InteractiveElement as _, IntoElement,
    ParentElement as _, Render, SharedString, StatefulInteractiveElement as _, Styled as _,
    Subscription, TransformationMatrix, WeakEntity, Window, canvas, div, percentage,
    prelude::FluentBuilder as _, px, relative, rgb,
};
use loft_protocol::{
    ChatUse, ContextUse, DayTokens, ErrorCode, HarnessId, Request, Response, ThreadId,
    ThreadStatus, Tokens, dollars,
};

/// How full the context is before the card offers to compact it.
const FULL: f32 = 0.7;

const WIDTH: f32 = 320.;
const MARGIN: f32 = 12.;
const LINE: f32 = 21.;
const HEAD: f32 = 24.;
const HALF: f32 = 76.;
const BAR: f32 = 16.;
const CHART: f32 = 48.;
/// Between a row of lines and what stands over it: a rule with room around it.
const APART: f32 = 11.;

/// What tokens are for, in the order they are shown.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    CacheRead,
    CacheWrite,
    NewInput,
    Input,
    Answer,
    Thinking,
}

const KINDS: [Kind; 6] = [
    Kind::CacheRead,
    Kind::CacheWrite,
    Kind::NewInput,
    Kind::Input,
    Kind::Answer,
    Kind::Thinking,
];

impl Kind {
    fn name(self) -> &'static str {
        match self {
            Kind::CacheRead => "Read from cache",
            Kind::CacheWrite => "Written to cache",
            Kind::NewInput => "New input",
            Kind::Input => "Input",
            Kind::Answer => "Answer",
            Kind::Thinking => "Thinking",
        }
    }

    /// The agent wrote it; the rest is what it read.
    fn is_written(self) -> bool {
        matches!(self, Kind::Answer | Kind::Thinking)
    }

    /// As in the Mac browser and on the iPhone.
    fn color(self, p: &Palette) -> Hsla {
        let pick = |light, dark| Hsla::from(rgb(if p.dark { dark } else { light }));
        match self {
            Kind::CacheRead => pick(0xcbc7bc, 0x55524b),
            Kind::CacheWrite => pick(0x85817a, 0x97938a),
            Kind::NewInput | Kind::Input => p.foreground,
            Kind::Answer => p.red,
            Kind::Thinking => pick(0xeba9a2, 0x8c3f3f),
        }
    }

    fn of(self, tokens: &Tokens) -> u64 {
        let count = match self {
            Kind::CacheRead => tokens.cache_read,
            Kind::CacheWrite => tokens.cache_write,
            Kind::NewInput => tokens.new_input,
            Kind::Input => tokens.input,
            Kind::Answer => tokens.answer,
            Kind::Thinking => tokens.thinking,
        };
        count.unwrap_or(0)
    }
}

/// The parts there are of it.
fn parts(tokens: &Tokens) -> impl Iterator<Item = (Kind, u64)> + '_ {
    let all = KINDS.into_iter().map(|kind| (kind, kind.of(tokens)));
    all.filter(|(_, count)| *count > 0)
}

/// Its parts are all of it, each counted once: a bar can be drawn of them.
fn adds_up(tokens: &Tokens) -> bool {
    let sum = parts(tokens).try_fold(0_u64, |sum, (_, count)| sum.checked_add(count));
    sum.is_some_and(|sum| sum > 0 && sum == tokens.total)
}

/// Where each kind begins in a bar and how wide it is there: 2 between two of them, and never too narrow to be seen. One with nothing
/// in it has no width.
fn spots(tokens: Option<&Tokens>, width: f32) -> [(f32, f32); 6] {
    const GAP: f32 = 2.;
    const LEAST: f32 = 5.;
    let shares = KINDS.map(|kind| tokens.map_or(0., |tokens| kind.of(tokens) as f64));
    let mut shown: Vec<f64> = shares.into_iter().filter(|share| *share > 0.).collect();
    shown.sort_by(f64::total_cmp);
    let mut room = (width - GAP * shown.len().saturating_sub(1) as f32).max(0.);
    let mut sum: f64 = shown.iter().sum();
    let mut small = 0.;
    // What the narrowest get more is taken from the rest.
    for share in shown.iter().take(shown.len().saturating_sub(1)) {
        if (share / sum) as f32 * room >= LEAST {
            break;
        }
        small = *share;
        room -= LEAST;
        sum -= share;
    }
    let mut x = 0.;
    shares.map(|share| {
        let own = match share {
            0. => return (x, 0.),
            share if share <= small => LEAST,
            share => (share / sum) as f32 * room,
        };
        let start = x;
        x += own + GAP;
        (start, own)
    })
}

/// 950, 9.9k, 84k, 1.23M.
pub(crate) fn count(n: u64) -> String {
    let short = |by: f64, digits: usize, unit: &str| {
        let text = format!("{:.digits$}", n as f64 / by);
        let text = match text.contains('.') {
            true => text.trim_end_matches('0').trim_end_matches('.'),
            false => &text,
        };
        format!("{text}{unit}")
    };
    match n {
        0..1_000 => n.to_string(),
        1_000..9_950 => short(1e3, 1, "k"),
        9_950..999_500 => short(1e3, 0, "k"),
        999_500..9_995_000 => short(1e6, 2, "M"),
        9_995_000..999_950_000 => short(1e6, 1, "M"),
        _ => short(1e9, 2, "B"),
    }
}

/// "Today", "Yesterday", "Dec 25".
fn day(date: &str, today: chrono::NaiveDate) -> String {
    let Ok(day) = chrono::NaiveDate::parse_from_str(date, "%Y-%m-%d") else {
        return date.to_owned();
    };
    match (today - day).num_days() {
        // (An agent may count in another zone, where tomorrow has begun.)
        ..=0 => "Today".into(),
        1 => "Yesterday".into(),
        _ => day.format("%b %-d").to_string(),
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Span {
    Reply,
    Whole,
}

impl Span {
    fn name(self) -> &'static str {
        match self {
            Span::Reply => "Last reply",
            Span::Whole => "Whole chat",
        }
    }
}

/// What its agent said of a chat until now.
#[derive(Clone, Default)]
struct Said {
    context: Option<ContextUse>,
    reply: Option<Tokens>,
    whole: Option<Tokens>,
    cost_usd: Option<f64>,
    at_rates: bool,
}

/// What is in the agent's context, as it said last.
pub(crate) fn context_of(model: &loft_client::model::ThreadModel) -> Option<ContextUse> {
    let agent = &model.thread.harness;
    let of_agent = || {
        let turns = model.turns.iter().rev();
        turns.filter(move |turn| turn.harness.as_ref().unwrap_or(agent) == agent)
    };
    let mut context = of_agent().find_map(|turn| turn.context)?;
    // A window said once (Claude says it at a turn's end) still holds.
    if context.window.is_none() {
        context.window = of_agent().find_map(|turn| turn.context?.window);
    }
    Some(context)
}

/// How full a context is, 0 to 1.
fn fullness(context: ContextUse) -> Option<f32> {
    let window = context.window.filter(|window| *window > 0)?;
    Some(context.tokens as f32 / window as f32)
}

/// For the header, which is drawn with every word of an answer: how full the
/// context is, if that is known. `None`: there is nothing to show.
pub(crate) fn glance(store: &AppStore, id: &ThreadId, cx: &App) -> Option<Option<f32>> {
    let model = store.threads.get(id)?.read(cx).model.as_ref()?;
    match context_of(model) {
        Some(context) => Some(fullness(context)),
        None => (!ChatUse::of(&model.turns).is_empty()).then_some(None),
    }
}

/// "42%". Something is never "0%", and never "100%" before it is.
pub(crate) fn percent(share: f32) -> String {
    let value = f64::from(share.min(9.99)) * 100.;
    match value {
        v if v > 0. && v < 1. => "<1%".into(),
        v if (99. ..100.).contains(&v) => "99%".into(),
        v => format!("{}%", v.round() as i64),
    }
}

/// What the header says beside the ring.
pub(crate) fn ring_words(full: Option<f32>) -> String {
    full.map_or_else(|| "Usage".into(), percent)
}

const RING: f32 = 15.;

/// How full the context is, as a ring that ink runs around.
pub(crate) fn ring(full: Option<f32>, p: &Palette) -> AnyElement {
    // At least 3 %, or it can't be seen. One drawing for each percent, which GPUI makes once and keeps.
    let share = full.filter(|full| *full > 0.);
    let share = share.map(|full| (full * 100.).round().clamp(3., 100.) as u32);
    let color = full_color(full.unwrap_or(0.), p);
    let track = p.foreground.opacity(0.16);
    div()
        .relative()
        .flex_none()
        .size(px(RING))
        .rounded_full()
        .border(px(2.4))
        .border_color(track)
        .children(share.map(|share| {
            canvas(
                |_, _, _| {},
                move |bounds, _, window, cx| {
                    // (In front of the border it is inside of.)
                    let bounds = bounds.dilate(px(2.4));
                    let drawn = window.paint_svg(
                        bounds,
                        format!("usage/ring-{share}").into(),
                        Some(ring_svg(share).as_bytes()),
                        TransformationMatrix::unit(),
                        color,
                        cx,
                    );
                    if let Err(err) = drawn {
                        tracing::warn!("the usage ring: {err:#}");
                    }
                },
            )
            .size_full()
        }))
        .into_any_element()
}

fn ring_svg(share: u32) -> String {
    let radius = (RING - 2.4) / 2.;
    let whole = std::f32::consts::TAU * radius;
    let inked = whole * share as f32 / 100.;
    let half = RING / 2.;
    format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{RING}\" height=\"{RING}\" viewBox=\"0 0 {RING} {RING}\">\
         <circle cx=\"{half}\" cy=\"{half}\" r=\"{radius}\" fill=\"none\" stroke=\"#000\" stroke-width=\"2.4\" \
         stroke-linecap=\"round\" stroke-dasharray=\"{inked} {whole}\" transform=\"rotate(-90 {half} {half})\"/></svg>"
    )
}

impl Said {
    /// `None`: nothing.
    fn of(store: &AppStore, id: &ThreadId, cx: &App) -> Option<Self> {
        let model = store.threads.get(id)?.read(cx).model.as_ref()?;
        let context = context_of(model);
        let used = ChatUse::of(&model.turns);
        if context.is_none() && used.is_empty() {
            return None;
        }
        Some(Self {
            context,
            reply: used.reply.cloned(),
            whole: used.whole.cloned(),
            cost_usd: used.cost_usd,
            at_rates: used.at_rates,
        })
    }

    fn full(&self) -> Option<f32> {
        self.context.and_then(fullness)
    }

    fn tokens(&self, span: Span) -> Option<&Tokens> {
        match span {
            Span::Reply => self.reply.as_ref(),
            Span::Whole => self.whole.as_ref(),
        }
    }

    fn has_both(&self) -> bool {
        self.reply.is_some() && self.whole.is_some()
    }

    /// `wanted`, or the other when the agent doesn't report that.
    fn span(&self, wanted: Span) -> Option<Span> {
        let all = [wanted, Span::Reply, Span::Whole];
        all.into_iter().find(|span| self.tokens(*span).is_some())
    }

    fn spans(&self) -> impl Iterator<Item = &Tokens> {
        self.reply.iter().chain(&self.whole)
    }

    fn price_at_rates(&self) -> Option<String> {
        self.cost_usd.filter(|_| self.at_rates).map(dollars)
    }

    fn spent(&self) -> Option<String> {
        self.cost_usd.filter(|_| !self.at_rates).map(dollars)
    }
}

/// Ink, until little is left.
pub(crate) fn full_color(full: f32, p: &Palette) -> Hsla {
    match full {
        0.95.. => p.danger,
        0.8.. => p.warning,
        _ => p.foreground,
    }
}

pub(crate) struct UsageCard {
    store: Entity<AppStore>,
    thread: Option<ThreadId>,
    popover: Option<WeakEntity<PopoverState>>,
    /// What the tokens went to is unfolded.
    is_open: bool,
    span: Span,
    fold: Slide,
    /// From the last reply over to the whole chat.
    side: Slide,
    days: Vec<DayTokens>,
    days_of: Option<HarnessId>,
    days_come: Slide,
    pointed: Option<usize>,
    /// What is used of the agent's plan, once it said so.
    limits: Vec<Limit>,
    /// It answered, be it that there are none.
    has_answered: bool,
    /// The agent's version can't say what is left of its plan; a newer one can.
    is_too_old: bool,
    /// While it is: whether it is being updated, to ask it again after that.
    is_updating: bool,
    _updates: Option<Subscription>,
    /// It would say them of an account that nobody is signed in to.
    needs_account: bool,
}

impl UsageCard {
    pub fn new(store: Entity<AppStore>) -> Self {
        Self {
            store,
            thread: None,
            popover: None,
            is_open: false,
            span: Span::Reply,
            fold: Slide::default(),
            side: Slide::default(),
            days: Vec::new(),
            days_of: None,
            days_come: Slide::default(),
            pointed: None,
            limits: Vec::new(),
            has_answered: false,
            is_too_old: false,
            is_updating: false,
            _updates: None,
            needs_account: false,
        }
    }

    pub fn is_in(&mut self, popover: WeakEntity<PopoverState>) {
        self.popover = Some(popover);
    }

    /// It opens for this chat.
    pub fn opens(&mut self, thread: &ThreadId, agent: &HarnessId, cx: &mut Context<Self>) {
        self.thread = Some(thread.clone());
        self.pointed = None;
        // Nothing moves that nobody saw before.
        (self.fold, self.side, self.days_come) = Default::default();
        if self.days_of.as_ref() != Some(agent) {
            self.days.clear();
            self.limits.clear();
            self.has_answered = false;
            self.is_too_old(false, cx);
            self.needs_account = false;
            self.days_of = Some(agent.clone());
        }
        self.asks(agent, cx);
        cx.notify();
    }

    /// Its report about the plan: how much is used, and from one agent what its account used day by day.
    fn asks(&mut self, agent: &HarnessId, cx: &mut Context<Self>) {
        let has_plan = has_plan(agent) && self.is_on_plan(agent, cx);
        if has_plan && limit_agent_available(self.store.read(cx), agent.as_str()) {
            let (card, agent) = (cx.weak_entity(), agent.clone());
            let ask = Request::PlanLimits {
                harness: agent.clone(),
                refresh: false,
            };
            self.store.update(cx, |store, cx| {
                store.request_result(ask, cx, move |store, answer, cx| {
                    let is_too_old = agent.as_str() == HarnessId::ANTIGRAVITY
                        && matches!(&answer, Err(err) if err.code == ErrorCode::Unsupported);
                    let info = match answer {
                        Err(_) if is_too_old => serde_json::Value::Null,
                        Ok(Response::AgentInfo { info }) => info,
                        // Out of reach, or too old to say it: the card goes without.
                        Err(_) if agent.as_str() == HarnessId::OPENCODE => serde_json::Value::Null,
                        Err(err) => return store.fail(err.message, cx),
                        Ok(_) => return,
                    };
                    let is_updating = store.updating_harnesses.contains(&agent);
                    let _ = card.update(cx, |card, cx| {
                        if card.days_of == Some(agent) {
                            card.days = DayTokens::in_report(&info);
                            card.limits = crate::info_cards::limits(&info);
                            card.has_answered = true;
                            card.is_too_old(is_too_old, cx);
                            card.is_updating = is_updating;
                            card.needs_account = aere_limits::opencode::go_plan(&info)
                                .is_some_and(|plan| !plan.has_account);
                            cx.notify();
                        }
                    });
                });
            });
        }
    }

    /// The agent's version can't say what is left of its plan, or it can.
    fn is_too_old(&mut self, is_too_old: bool, cx: &mut Context<Self>) {
        self.is_too_old = is_too_old;
        self.is_updating = false;
        self._updates = is_too_old.then(|| {
            cx.observe(&self.store, |this, store, cx| {
                let Some(agent) = this.days_of.clone() else {
                    return;
                };
                let is = store.read(cx).updating_harnesses.contains(&agent);
                if std::mem::replace(&mut this.is_updating, is) != is {
                    if !is {
                        this.asks(&agent, cx);
                    }
                    cx.notify();
                }
            })
        });
    }

    fn closes(&self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(popover) = self.popover.clone() {
            // (It holds this card, which is being changed now.)
            window.defer(cx, move |window, cx| {
                let _ = popover.update(cx, |popover, cx| popover.dismiss(window, cx));
            });
        }
    }

    fn day_line(&self) -> Option<String> {
        let shown = self.pointed.and_then(|at| self.days.get(at));
        let shown = shown.or(self.days.last())?;
        let today = chrono::Local::now().date_naive();
        Some(format!(
            "{}, {}",
            day(&shown.date, today),
            count(shown.tokens)
        ))
    }

    fn context(&self, said: &Said, compact: Option<AnyElement>, p: &Palette) -> Option<AnyElement> {
        let context = said.context?;
        let full = said.full();
        let (tokens, share) = match (context.window, full) {
            (Some(window), Some(full)) => (
                format!("{} of {} tokens", count(context.tokens), count(window)),
                format!("{} full", percent(full)),
            ),
            _ => (format!("{} tokens", count(context.tokens)), String::new()),
        };
        Some(
            v_flex()
                .gap_1()
                .px(px(MARGIN))
                .pt_2()
                .pb_2p5()
                .child(heading("Context", p))
                .child(row(tokens, share, p))
                .children(full.map(|full| meter(full, full_color(full, p), p)))
                .children(compact.map(|button| h_flex().pt_1().justify_end().child(button)))
                .into_any_element(),
        )
    }

    /// Whether the chat's model is one that the agent's plan pays for:
    /// OpenCode has others beside those of its Go plan.
    fn is_on_plan(&self, agent: &HarnessId, cx: &App) -> bool {
        if agent.as_str() != HarnessId::OPENCODE {
            return true;
        }
        let thread = self.thread.as_ref();
        let state = thread.and_then(|id| self.store.read(cx).threads.get(id));
        let model = state.and_then(|state| state.read(cx).model.as_ref()?.thread.model.as_deref());
        model.is_some_and(aere_limits::opencode::is_on_go)
    }

    /// What is used of the agent's plan.
    fn plan(&self, p: &Palette, cx: &mut Context<Self>) -> Option<AnyElement> {
        let agent = self.days_of.as_ref()?;
        let is_opencode = agent.as_str() == HarnessId::OPENCODE;
        if !self.is_on_plan(agent, cx) {
            return None;
        }
        let lines = v_flex().gap_1().px(px(MARGIN)).pt_2().pb_2p5();
        let heading = heading(if is_opencode { "Go plan" } else { "Limits" }, p);
        let note = |note: &str| {
            let line = line(div(), note, "").child(note.to_owned());
            line.text_size(px(10.5)).text_color(p.muted_foreground)
        };
        if is_opencode && self.needs_account {
            let lines = lines.child(heading).child(note(SIGN_IN_TO_OPENCODE));
            return Some(lines.into_any_element());
        }
        if self.is_too_old {
            return Some(self.update_row(agent.clone(), lines, p, cx));
        }
        let has_none = self.has_answered && self.limits.is_empty();
        if !has_plan(agent) || has_none && !is_opencode {
            let agent = crate::workspace::harness_name(agent);
            let note = note(&format!("{agent} doesn't report plan limits."));
            return Some(lines.child(note).into_any_element());
        }
        if self.limits.is_empty() {
            return None;
        }
        let lines = lines.child(heading);
        let limits = self.limits.iter().map(|limit| {
            let used = format!("{} used", percent(limit.used));
            let said = match &limit.resets {
                Some(at) => format!("{used} · resets {at}"),
                None => used,
            };
            let color = full_color(if limit.is_reached { 1. } else { limit.used }, p);
            v_flex()
                .gap_1()
                .child(row(limit.name.clone(), said, p))
                .child(meter(limit.used, color, p))
        });
        Some(lines.children(limits).into_any_element())
    }

    /// For an agent too old to say what is left of its plan.
    fn update_row(
        &self,
        agent: HarnessId,
        lines: gpui_kit::Div,
        p: &Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let name = crate::workspace::harness_name(&agent);
        let store = self.store.read(cx);
        let version = (store.harness_status.get(&agent))
            .and_then(|status| crate::settings::agents::short_version(status.version.as_ref()?));
        let which = match version {
            Some(version) => format!("{name} {version}"),
            None => format!("This version of {name}"),
        };
        let said = format!("{which} doesn't report plan limits. A newer one does.");
        let is_updating = store.updating_harnesses.contains(&agent);
        // (Another computer's agents are updated there.)
        let can_update = !is_updating && !store.is_elsewhere();
        let note = |said: String| {
            let line = line(div(), &said, "").child(said);
            line.text_size(px(10.5)).text_color(p.muted_foreground)
        };
        let button = can_update.then(|| {
            let button = buttons::soft("usage-update")
                .debug_selector(|| "usage-update".into())
                .low()
                .label(format!("Update {name}"))
                .tooltip("Gets its newest version")
                .on_click(cx.listener(move |this, _, _, cx| {
                    let agent = agent.clone();
                    (this.store).update(cx, |store, cx| store.update_harness(agent, cx));
                }));
            h_flex().pt_1().justify_end().child(button)
        });
        lines
            .child(note(said))
            .children(is_updating.then(|| note(format!("Updating {name}…"))))
            .children(button)
            .into_any_element()
    }

    /// To what stands in the context.
    fn fills(&self, p: &Palette, cx: &mut Context<Self>) -> AnyElement {
        let words = "See what fills the context";
        line(h_flex(), words, "")
            .id("usage-fills")
            .h(px(32.))
            .px(px(MARGIN))
            .items_center()
            .border_t_1()
            .border_color(p.border)
            .text_xs()
            .cursor_pointer()
            .hover(|d| d.bg(p.hover))
            .says(words)
            .child(div().flex_1().child(words))
            .child(Icon::new(IconName::ChevronRight).xsmall())
            .claims_press()
            .on_click(cx.listener(|this, _, window, cx| {
                this.closes(window, cx);
                window.dispatch_action(Box::new(crate::workspace::OpenContextInspector), cx);
            }))
            .into_any_element()
    }

    fn compact_button(&self, full: Option<f32>, cx: &mut Context<Self>) -> Option<AnyElement> {
        full.filter(|full| *full >= FULL)?;
        let id = self.thread.clone()?;
        let store = self.store.read(cx);
        let model = store.threads.get(&id)?.read(cx).model.as_ref()?;
        if !crate::model_picker::can_compact(&model.thread.harness) {
            return None;
        }
        let is_idle = matches!(
            model.thread.status,
            ThreadStatus::Idle | ThreadStatus::Error
        );
        let button = buttons::soft("context-compact-now")
            .low()
            .icon(IconName::FoldVertical)
            .label("Compact now")
            .disabled(!is_idle)
            .tooltip(if is_idle {
                "Summarize the conversation so far (/compact)"
            } else {
                "Waits for the running turn to end"
            })
            .on_click(cx.listener(move |this, _, window, cx| {
                let id = id.clone();
                this.store.update(cx, |store, cx| {
                    store.send_message(id, "/compact".into(), Vec::new(), cx)
                });
                this.closes(window, cx);
            }));
        Some(button.into_any_element())
    }

    /// "Tokens" with the total, and what they went to, folded away under it.
    fn tokens(
        &mut self,
        said: &Said,
        width: f32,
        p: &Palette,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let span = said.span(self.span)?;
        let total = count(said.tokens(span)?.total);
        let has_more = said.has_both()
            || said.price_at_rates().is_some()
            || !self.days.is_empty()
            || (said.spans()).any(|it| parts(it).next().is_some() || !it.models.is_empty());
        let open = self.fold.update(self.is_open && has_more, window, cx);
        let head = h_flex()
            .id("usage-tokens")
            .h(px(30.))
            .px(px(MARGIN))
            .gap_1p5()
            .items_center()
            .text_sm()
            .child(
                div()
                    .flex_1()
                    .font_weight(FontWeight::MEDIUM)
                    .child("Tokens"),
            )
            .child(line(div(), "Tokens", &total).child(total))
            .when(has_more, |head| {
                head.cursor_pointer()
                    .hover(|d| d.bg(p.hover))
                    .unfolds("What was used, by kind", self.is_open)
                    .child(
                        Icon::new(IconName::ChevronDown)
                            .xsmall()
                            .text_color(p.muted_foreground)
                            .rotate(percentage(open / 2.)),
                    )
                    .claims_press()
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.is_open = !this.is_open;
                        cx.notify();
                    }))
            });
        #[cfg(all(test, feature = "test-support"))]
        let head = head.debug_selector(|| "usage-tokens".into());
        let details = (open > 0.).then(|| {
            let (details, height) = self.details(said, span, width, p, window, cx);
            div()
                .h(px(height * open))
                .overflow_hidden()
                .opacity(open)
                .child(details)
        });
        let all = v_flex().child(head).children(details);
        Some(all.into_any_element())
    }

    /// What unfolds, and how high it is now.
    fn details(
        &mut self,
        said: &Said,
        span: Span,
        width: f32,
        p: &Palette,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> (AnyElement, f32) {
        let side = self.side.update(span == Span::Whole, window, cx);
        // The spans that show now, each with how much: both while one goes over into the other.
        let shown: Vec<_> = [(Span::Reply, 1. - side), (Span::Whole, side)]
            .into_iter()
            .filter(|(_, much)| *much > 0.)
            .filter_map(|(span, much)| Some((said.tokens(span)?, much)))
            .collect();
        let between = |of: &dyn Fn(&Tokens) -> f32| -> f32 {
            shown.iter().map(|(tokens, much)| of(tokens) * much).sum()
        };
        let stacked = |of: &dyn Fn(&Tokens) -> AnyElement, height: f32| {
            let one = |(tokens, much): &(&Tokens, f32)| {
                let one = div().absolute().top_0().left_0().w_full();
                one.opacity(*much).child(of(tokens))
            };
            div()
                .relative()
                .h(px(height))
                .overflow_hidden()
                .children(shown.iter().map(one))
        };

        let head = match said.has_both() {
            true => self.switch(span, side, p, cx),
            false => div()
                .text_xs()
                .text_color(p.muted_foreground)
                .child(span.name())
                .into_any_element(),
        };
        let bar = between(&|it| if adds_up(it) { BAR + 8. } else { 0. });
        // The columns stay where they are in either span.
        let has = |written: bool| {
            let mut all = said.spans().flat_map(parts);
            all.any(|(kind, _)| kind.is_written() == written)
        };
        let columns = (has(false), has(true));
        let lines = |it: &Tokens| {
            let written = parts(it).filter(|(kind, _)| kind.is_written()).count();
            written.max(parts(it).count() - written) as f32 * LINE
        };
        let models = |it: &Tokens| match it.models.len() {
            0 => 0.,
            n => n as f32 * LINE + APART,
        };
        let (legend_height, models_height) = (between(&lines), between(&models));
        let price = said.price_at_rates();
        let came = self.days_come.update(!self.days.is_empty(), window, cx);
        let days_height = (APART + LINE + 4. + CHART) * came;

        let height = HEAD
            + 8.
            + bar
            + legend_height
            + models_height
            + price.as_ref().map_or(0., |_| APART + LINE)
            + days_height
            + 10.;
        let details = v_flex()
            .h(px(height))
            .px(px(MARGIN))
            .child(h_flex().h(px(HEAD + 8.)).pb_2().justify_end().child(head))
            .child(
                div()
                    .h(px(bar))
                    .overflow_hidden()
                    .child(spans_bar(said, side, width, p)),
            )
            .child(stacked(&|it| legend(it, columns, p), legend_height))
            .child(stacked(&|it| models_list(it, p), models_height))
            .children(price.map(|price| apart(p).child(row(AT_RATES, price, p))))
            .when(came > 0., |d| {
                d.child(
                    div()
                        .h(px(days_height))
                        .overflow_hidden()
                        .opacity(came)
                        .child(self.days(width, p, cx)),
                )
            });
        (details.into_any_element(), height)
    }

    /// The last reply | the whole chat.
    fn switch(&self, span: Span, side: f32, p: &Palette, cx: &mut Context<Self>) -> AnyElement {
        let names = |color: Hsla| {
            h_flex()
                .absolute()
                .top_0()
                .h(px(HEAD))
                .w(px(2. * HALF))
                .text_xs()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(color)
                .children([Span::Reply, Span::Whole].map(|span| {
                    let name = div().w(px(HALF)).flex_none().text_center();
                    name.child(span.name())
                }))
        };
        let thumb = HALF * side;
        div()
            .relative()
            .flex_none()
            .w(px(2. * HALF))
            .h(px(HEAD))
            .child(names(p.foreground))
            // The words change their colour where the thumb is.
            .child(
                div()
                    .absolute()
                    .top_0()
                    .left(px(thumb))
                    .w(px(HALF))
                    .h(px(HEAD))
                    .overflow_hidden()
                    .rounded(px(Corners::Row.radius()))
                    .bg(p.foreground)
                    .child(names(p.background).left(px(-thumb))),
            )
            .child(ink::outline(Corners::Row, p.foreground))
            .children([(Span::Reply, 0.), (Span::Whole, HALF)].map(|(it, x)| {
                let half = div()
                    .id(it.name())
                    .absolute()
                    .top_0()
                    .left(px(x))
                    .w(px(HALF))
                    .h(px(HEAD))
                    .says(it.name())
                    .picked(it == span)
                    .when(it != span, |d| d.cursor_pointer())
                    .claims_press()
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.span = it;
                        cx.notify();
                    }));
                #[cfg(all(test, feature = "test-support"))]
                let half = half.debug_selector(move || it.name().into());
                half
            }))
            .into_any_element()
    }

    /// The account's last days, each a bar; the one under the pointer says how much it was.
    fn days(&self, width: f32, p: &Palette, cx: &mut Context<Self>) -> AnyElement {
        let most = self.days.iter().map(|day| day.tokens).max();
        let most = most.unwrap_or(0).max(1) as f32;
        let step = width / self.days.len().max(1) as f32;
        let picked = self.pointed.unwrap_or(self.days.len().saturating_sub(1));
        let bars = self.days.iter().enumerate().map(|(at, day)| {
            let color = match at == picked {
                true => p.foreground,
                false => Kind::CacheRead.color(p),
            };
            // (Never wider than a finger of ink, when there are only a few.)
            let bar = div()
                .w(px((step - 4.).clamp(1., 22.)))
                .h(px((CHART * day.tokens as f32 / most).max(2.)))
                .rounded_t(px(3.))
                .bg(color);
            h_flex()
                .id(("usage-day", at))
                .w(px(step))
                .h_full()
                .items_end()
                .justify_center()
                .on_hover(cx.listener(move |this, is_over: &bool, _, cx| {
                    match is_over {
                        true => this.pointed = Some(at),
                        false if this.pointed == Some(at) => this.pointed = None,
                        false => {}
                    }
                    cx.notify();
                }))
                .child(bar)
        });
        apart(p)
            .child(row(ALL_CHATS, self.day_line().unwrap_or_default(), p))
            .child(h_flex().mt_1().h(px(CHART)).children(bars))
            .into_any_element()
    }

    /// To what all chats used, and what is left of each plan.
    fn more(&self, p: &Palette, cx: &mut Context<Self>) -> AnyElement {
        h_flex()
            .id("usage-more")
            .h(px(32.))
            .px(px(MARGIN))
            .items_center()
            .border_t_1()
            .border_color(p.border)
            .text_xs()
            .text_color(p.muted_foreground)
            .cursor_pointer()
            .hover(|d| d.bg(p.hover).text_color(p.foreground))
            .says("All chats and plan limits")
            .child(div().flex_1().child("All chats and plan limits"))
            .child(Icon::new(IconName::ChevronRight).xsmall())
            .claims_press()
            .on_click(cx.listener(|this, _, window, cx| {
                this.closes(window, cx);
                let usage = crate::settings::Section::Usage;
                crate::settings::open(this.store.clone(), Some(usage), cx);
            }))
            .into_any_element()
    }
}

const AT_RATES: &str = "This chat at API rates";
const ALL_CHATS: &str = "All chats, by day";
const SPENT: &str = "Spent";

/// A test finds a line by its words.
fn line(line: gpui_kit::Div, _name: &str, _value: &str) -> gpui_kit::Div {
    #[cfg(all(test, feature = "test-support"))]
    let line = line.debug_selector(|| format!("{_name} {_value}"));
    line
}

/// A name, and its number at the right end.
fn row(name: impl Into<SharedString>, value: String, p: &Palette) -> gpui_kit::Div {
    let name = name.into();
    line(h_flex(), &name, &value)
        .h(px(LINE))
        .gap_2()
        .items_center()
        .text_xs()
        .child(div().flex_1().min_w_0().truncate().child(name))
        .child(
            div()
                .flex_none()
                .text_color(p.muted_foreground)
                .child(value),
        )
}

/// Small capitals over a part of the card.
fn heading(words: &str, p: &Palette) -> gpui_kit::Div {
    line(div(), words, "")
        .text_size(px(10.))
        .font_weight(FontWeight::BOLD)
        .text_color(p.muted_foreground)
        .child(words.to_uppercase())
}

fn meter(share: f32, color: Hsla, p: &Palette) -> gpui_kit::Div {
    div().h(px(6.)).w_full().rounded_full().bg(p.muted).child(
        div()
            .h_full()
            .rounded_full()
            .w(relative(share.clamp(0., 1.)))
            .bg(color),
    )
}

/// The agent can say how much of its plan is used.
fn has_plan(agent: &HarnessId) -> bool {
    LIMIT_AGENTS.iter().any(|(id, _)| *id == agent.as_str())
}

/// Under a rule, with what comes before it over that.
fn apart(p: &Palette) -> gpui_kit::Div {
    v_flex()
        .child(div().h(px(5.)))
        .child(div().h(px(1.)).bg(p.border))
        .child(div().h(px(APART - 6.)))
}

/// One bar of both spans, `side` of the way from the reply's to the chat's.
fn spans_bar(said: &Said, side: f32, width: f32, p: &Palette) -> AnyElement {
    let of = |tokens: &Option<Tokens>| tokens.clone().filter(adds_up);
    let (reply, whole) = (of(&said.reply), of(&said.whole));
    // One whose other count can't be drawn comes and goes.
    let much = match (&reply, &whole) {
        (Some(_), Some(_)) => 1.,
        (Some(_), None) => 1. - side,
        (None, _) => side,
    };
    let (from, to) = (
        spots(reply.as_ref().or(whole.as_ref()), width),
        spots(whole.as_ref().or(reply.as_ref()), width),
    );
    let between = |from: f32, to: f32| from + (to - from) * side;
    let pieces = KINDS.iter().enumerate().filter_map(|(at, kind)| {
        let x = between(from[at].0, to[at].0);
        let own = between(from[at].1, to[at].1);
        (own > 0.2).then(|| {
            div()
                .absolute()
                .top_0()
                .left(px(x))
                .w(px(own))
                .h_full()
                .bg(kind.color(p))
                .when(x < 1., |d| d.rounded_l(px(6.)))
                .when(x + own > width - 1., |d| d.rounded_r(px(6.)))
        })
    });
    div()
        .relative()
        .w(px(width))
        .h(px(BAR))
        .opacity(much)
        .children(pieces)
        .child(
            div()
                .absolute()
                .top_0()
                .left_0()
                .size_full()
                .rounded(px(6.))
                .border(px(1.5))
                .border_color(p.foreground),
        )
        .into_any_element()
}

/// What was read, and beside it what was written.
fn legend(tokens: &Tokens, columns: (bool, bool), p: &Palette) -> AnyElement {
    let column = |written: bool| {
        let own = parts(tokens).filter(move |(kind, _)| kind.is_written() == written);
        v_flex().flex_1().min_w_0().children(own.map(|(kind, n)| {
            let n = count(n);
            line(h_flex(), kind.name(), &n)
                .h(px(LINE))
                .gap_1p5()
                .items_center()
                .text_xs()
                .child(
                    div()
                        .flex_none()
                        .size(px(9.))
                        .rounded(px(3.))
                        .bg(kind.color(p)),
                )
                .child(div().flex_1().min_w_0().truncate().child(kind.name()))
                .child(div().flex_none().font_weight(FontWeight::SEMIBOLD).child(n))
        }))
    };
    h_flex()
        .items_start()
        .gap_4()
        .when(columns.0, |d| d.child(column(false)))
        .when(columns.1, |d| d.child(column(true)))
        .into_any_element()
}

fn models_list(tokens: &Tokens, p: &Palette) -> AnyElement {
    let models = tokens.models.iter();
    let rows = models.map(|model| row(model.name.clone(), count(model.total), p));
    apart(p).children(rows).into_any_element()
}

impl Render for UsageCard {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = Palette::of(cx);
        let card = theme::popover_width(window, WIDTH);
        let width = f32::from(card) - 2. * MARGIN;
        let id = self.thread.as_ref();
        let said = id.and_then(|id| Said::of(self.store.read(cx), id, cx));
        let said = said.unwrap_or_default();
        let compact = self.compact_button(said.full(), cx);
        let agent = self.days_of.as_ref();
        let compacts = agent.is_some_and(crate::model_picker::can_compact);
        let fills = said.context.is_some().then(|| self.fills(&p, cx));
        let context = self.context(&said, compact, &p);
        let plan = self.plan(&p, cx);
        let tokens = self.tokens(&said, width, &p, window, cx);
        // Nothing to unfold them from.
        let price = said.price_at_rates().filter(|_| tokens.is_none());
        let has_use = tokens.is_some() || said.cost_usd.is_some();
        v_flex()
            .w(card)
            .rounded(px(12.))
            .overflow_hidden()
            .children(context)
            .children(plan.map(|plan| div().border_t_1().border_color(p.border).child(plan)))
            .when(has_use, |d| {
                d.child(
                    v_flex()
                        .py_1()
                        .border_t_1()
                        .border_color(p.border)
                        .children(tokens)
                        .children(
                            said.spent()
                                .map(|spent| div().px(px(MARGIN)).child(row(SPENT, spent, &p))),
                        )
                        .children(
                            price.map(|price| div().px(px(MARGIN)).child(row(AT_RATES, price, &p))),
                        ),
                )
            })
            .when(compacts, |d| {
                let row =
                    crate::model_picker::compaction_row(&self.store, "context-compact", &p, cx);
                d.child(row)
            })
            .children(fills)
            .child(self.more(&p, cx))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_are_short() {
        for (n, said) in [
            (0, "0"),
            (950, "950"),
            (1_000, "1k"),
            (9_949, "9.9k"),
            (9_950, "10k"),
            (84_400, "84k"),
            (100_000, "100k"),
            (999_499, "999k"),
            (999_500, "1M"),
            (1_234_000, "1.23M"),
            (10_000_000, "10M"),
            (84_260_000, "84.3M"),
            (2_000_000_000, "2B"),
        ] {
            assert_eq!(count(n), said);
        }
    }

    #[test]
    fn a_share_is_never_nothing_nor_all_too_early() {
        for (share, said) in [
            (0., "0%"),
            (0.004, "<1%"),
            (0.42, "42%"),
            (0.994, "99%"),
            (0.999, "99%"),
            (1., "100%"),
            (1e30, "999%"),
        ] {
            assert_eq!(percent(share), said);
        }
        assert_eq!(ring_words(None), "Usage");
    }

    #[test]
    fn the_ring_is_inked_as_far_as_the_chat_is_full() {
        let inked = |share| {
            let drawn = ring_svg(share);
            let dashes = drawn.split("stroke-dasharray=\"").nth(1).unwrap();
            let mut dashes = dashes.split('"').next().unwrap().split(' ');
            let mut next = || dashes.next().unwrap().parse::<f32>().unwrap();
            next() / next()
        };
        for share in [3, 42, 100] {
            assert!((inked(share) - share as f32 / 100.).abs() < 0.001);
        }
    }

    #[test]
    fn a_day_is_said_from_today() {
        let today = chrono::NaiveDate::from_ymd_opt(2027, 1, 1).unwrap();
        for (date, said) in [
            ("2027-01-02", "Today"),
            ("2027-01-01", "Today"),
            ("2026-12-31", "Yesterday"),
            ("2026-12-05", "Dec 5"),
            ("2026-13-05", "2026-13-05"),
        ] {
            assert_eq!(day(date, today), said);
        }
    }

    #[test]
    fn a_bar_is_drawn_only_of_all_of_it() {
        let mut tokens = Tokens {
            total: 1_000,
            cache_read: Some(900),
            cache_write: Some(0),
            new_input: Some(1),
            answer: Some(99),
            ..Tokens::default()
        };
        assert!(adds_up(&tokens));
        // 300 wide: the gaps, and what is too small to be seen gets more.
        let spots = spots(Some(&tokens), 304.);
        let widths = spots.map(|(_, width)| width.round());
        assert_eq!(widths, [266., 0., 5., 0., 29., 0.]);
        let last = spots[4];
        assert!((last.0 + last.1 - 304.).abs() < 0.01, "{spots:?}");
        tokens.thinking = Some(5);
        assert!(!adds_up(&tokens));
        (tokens.total, tokens.answer) = (u64::MAX, Some(u64::MAX));
        assert!(!adds_up(&tokens));
        assert!(!adds_up(&Tokens::default()));
        assert_eq!(super::spots(None, 300.), [(0., 0.); 6]);
    }
}
