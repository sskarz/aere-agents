// Changed for Aere Agents.
//! Settings ▸ Usage: what the agents have used across every thread, in
//! tokens or cost (by day, agent, model, project and thread, from the
//! daemon's `UsageReport`), and each installed agent's plan limits.

use super::SettingsView;
use super::look::Boxes;
use crate::buttons::{self, Tip as _};
use crate::plan_limits::{LIMIT_AGENTS, SIGN_IN_TO_OPENCODE, limit_agent_available};
use crate::reader::Says as _;
use crate::spinner::Spinner;
use crate::theme::Palette;
use crate::usage_card::count;
use chrono::Datelike as _;
use gpui_kit::assets::IconName;
use gpui_kit::component::date_picker::{
    DatePicker, DatePickerEvent, DatePickerState, DateRangePreset, DateTime,
};
use gpui_kit::component::{Sizable as _, h_flex, v_flex};
use gpui_kit::{
    AnyElement, AppContext as _, Context, Entity, FontWeight, Hsla, InteractiveElement as _,
    IntoElement, ParentElement as _, SharedString, StatefulInteractiveElement as _, Styled as _,
    Subscription, Window, div, prelude::FluentBuilder as _, px, relative,
};
use loft_protocol::{HarnessId, Request, Response, dollars};
use serde_json::Value;
use std::collections::HashMap;

#[derive(Default)]
pub(super) struct UsagePage {
    report: Option<Value>,
    loading: bool,
    /// The last one asked for didn't come: asked again only by the person.
    failed: bool,
    /// The local days shown (days since 1970-01-01); `None`: since the
    /// first turn / up to today. The page opens on the last 30 days.
    from: Option<i64>,
    to: Option<i64>,
    picker: Option<Entity<DatePickerState>>,
    _picker_sub: Option<Subscription>,
    /// What the numbers count, and what the table is broken down by.
    metric: Metric,
    by: By,
    /// Per agent: `None` asking, `Some(Ok)` its report, `Some(Err)` why not.
    limits: HashMap<&'static str, Option<Result<Value, String>>>,
}

impl UsagePage {
    /// The first report is on its way.
    pub(super) fn is_adding_up(&self) -> bool {
        self.report.is_none() && self.loading
    }
}

#[cfg(test)]
impl SettingsView {
    /// The engine works on the report, or has said it.
    pub(crate) fn hears_of_usage(&mut self, report: Option<Value>, cx: &mut Context<Self>) {
        (self.usage.loading, self.usage.report) = (report.is_none(), report);
        cx.notify();
    }
}

enum Limits<'a> {
    Unavailable,
    Asking,
    Ready(&'a Value),
    Failed(&'a str),
}

impl SettingsView {
    /// Ask the daemon for the report.
    pub(super) fn refresh_usage_report(&mut self, cx: &mut Context<Self>) {
        let Some(client) = self.store.read(cx).client() else {
            return;
        };
        self.usage.loading = true;
        self.usage.failed = false;
        let offset = chrono::Local::now().offset().local_minus_utc() / 60;
        let report = client.request(Request::UsageReport {
            utc_offset_min: offset,
            from_day: self.usage.from,
            to_day: self.usage.to,
        });
        cx.spawn(async move |this, cx| {
            let result = report.await;
            let _ = this.update(cx, |this, cx| {
                this.usage.loading = false;
                this.usage.failed = !matches!(result, Ok(Response::Json { .. }));
                match result {
                    Ok(Response::Json { value }) => this.usage.report = Some(value),
                    Ok(_) => {}
                    Err(err) => this.error = Some(err.message),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// Ask the daemon for the report and the agents for their limits.
    pub(super) fn refresh_usage(&mut self, force_limits: bool, cx: &mut Context<Self>) {
        let Some(client) = self.store.read(cx).client() else {
            return;
        };
        self.refresh_usage_report(cx);
        // Limits: asked directly of each installed agent (no thread session).
        for (agent, _) in LIMIT_AGENTS {
            if !limit_agent_available(self.store.read(cx), agent) {
                self.usage.limits.remove(agent);
                continue;
            }
            self.usage.limits.insert(agent, None);
            let ask = client.request(Request::PlanLimits {
                harness: HarnessId(agent.into()),
                refresh: force_limits,
            });
            cx.spawn(async move |this, cx| {
                let result = ask.await;
                let _ = this.update(cx, |this, cx| {
                    let got = match result {
                        Ok(Response::AgentInfo { info }) => Ok(info),
                        Ok(_) => Err("The agent gave no report.".to_owned()),
                        Err(err) => Err(err.message),
                    };
                    this.usage.limits.insert(agent, Some(got));
                    cx.notify();
                });
            })
            .detach();
        }
        cx.notify();
    }

    /// The range picker, made once: the last 30 days to start with.
    fn usage_picker(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<DatePickerState> {
        if let Some(picker) = &self.usage.picker {
            return picker.clone();
        }
        let today = chrono::Local::now().date_naive();
        let start = today - chrono::Days::new(29);
        self.usage.from = Some(epoch_day(start));
        self.usage.to = Some(epoch_day(today));
        let narrow = self.narrow;
        let picker = cx.new(|cx| {
            let mut state = DatePickerState::range(window, cx)
                .date_format("%b %-d, %Y")
                .number_of_months(if narrow { 1 } else { 2 });
            state.set_date((start, today), window, cx);
            state
        });
        let sub = cx.subscribe(&picker, |this, _, event: &DatePickerEvent, cx| {
            let DatePickerEvent::Change(value) = event;
            let (from, to) = match value {
                DateTime::Range(start, end) => (start.map(|d| d.date()), end.map(|d| d.date())),
                DateTime::Single(day) => (day.map(|d| d.date()), day.map(|d| d.date())),
            };
            // Half a range: wait for its other end.
            if from.is_some() != to.is_some() {
                return;
            }
            this.usage.from = from.map(epoch_day);
            this.usage.to = to.map(epoch_day);
            this.refresh_usage(false, cx);
        });
        self.usage.picker = Some(picker.clone());
        self.usage._picker_sub = Some(sub);
        picker
    }

    pub(super) fn usage_page(
        &mut self,
        p: &Palette,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let picker = self.usage_picker(window, cx);
        if self.usage.report.is_none() && !self.usage.loading && !self.usage.failed {
            self.refresh_usage(false, cx);
        }
        // Money only where an agent said something of it.
        let has_cost = (self.usage.report.as_ref()).is_some_and(|r| cost(&r["range"]).is_some());
        let metric = if has_cost {
            self.usage.metric
        } else {
            Metric::Tokens
        };
        let toolbar = self.usage_toolbar(&picker, has_cost, p, cx);
        let mut page = self.boxes(p).under(toolbar);
        match self.usage.report.clone() {
            None if self.usage.failed => {}
            None => {
                page = page.under(
                    h_flex()
                        .gap_2()
                        .py_6()
                        .text_sm()
                        .text_color(p.muted_foreground)
                        .child(Spinner::new().xsmall().color(p.muted_foreground))
                        .child("Adding up your threads…"),
                );
            }
            Some(r) => {
                let range = range_words(&r);
                let narrow = self.narrow;
                page = page
                    .under(all_agents_summary(&r, p))
                    .under(hero(&r, metric, &range, narrow, p))
                    .under(day_chart(&r, metric, p))
                    .part("Totals")
                    .child(div().py(px(10.)).child(totals(&r["range"], narrow, p)));
                if metric == Metric::Tokens {
                    let types = by_type(&r["range"], p);
                    page = page
                        .part("Tokens by type")
                        .child(div().py(px(10.)).child(types));
                }
                page = self.breakdown(page, &r, metric, p, cx);
            }
        }
        page = page.part("Plan limits");
        for (agent, name) in LIMIT_AGENTS {
            let state = match self.usage.limits.get(agent) {
                None => Limits::Unavailable,
                Some(None) => Limits::Asking,
                Some(Some(Ok(v))) => Limits::Ready(v),
                Some(Some(Err(e))) => Limits::Failed(e),
            };
            page = page.child(limits_card(agent, name, state, p));
        }
        page.into_any_element()
    }

    fn usage_toolbar(
        &self,
        picker: &Entity<DatePickerState>,
        has_cost: bool,
        p: &Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let today = chrono::Local::now().date_naive();
        let days = |n: u64| today - chrono::Days::new(n);
        let month_start = today.with_day(1).unwrap_or(today);
        let last_month_end = month_start - chrono::Days::new(1);
        let last_month_start = last_month_end.with_day(1).unwrap_or(last_month_end);
        let year_start = today.with_ordinal(1).unwrap_or(today);
        let presets = vec![
            DateRangePreset::range("Today", today, today),
            DateRangePreset::range("Yesterday", days(1), days(1)),
            DateRangePreset::range("Last 7 days", days(6), today),
            DateRangePreset::range("Last 30 days", days(29), today),
            DateRangePreset::range("Last 90 days", days(89), today),
            DateRangePreset::range("This month", month_start, today),
            DateRangePreset::range("Last month", last_month_start, last_month_end),
            DateRangePreset::range("This year", year_start, today),
            DateRangePreset::date_time("All time", DateTime::Range(None, None)),
        ];
        let metric = self.usage.metric;
        let metric_ctl = has_cost.then(|| {
            segmented(
                "usage-metric",
                &[
                    ("Tokens", metric == Metric::Tokens),
                    ("Cost", metric == Metric::Cost),
                ],
                p,
                cx,
                |this, ix, cx| {
                    this.usage.metric = if ix == 0 {
                        Metric::Tokens
                    } else {
                        Metric::Cost
                    };
                    cx.notify();
                },
            )
        });
        let date_picker = DatePicker::new(picker)
            .small()
            .placeholder("All time")
            .presets(presets);
        // (gpui-kit's picker says only the days it has, and can't be pressed by a reader: a press on what stands around it lands on it.)
        let date_picker = div()
            .id("usage-days")
            .holds("Which days")
            .on_click(|_, _, _| {})
            .child(date_picker);
        let refresh = buttons::glyph("usage-refresh")
            .xsmall()
            .icon(IconName::RotateCcw)
            .tip("Refresh")
            .loading(self.usage.loading)
            .on_click(cx.listener(|this, _, _, cx| this.refresh_usage(true, cx)));
        if self.narrow {
            v_flex()
                .gap_2()
                .pb_2()
                .child(
                    h_flex()
                        .gap_2()
                        .items_center()
                        .children(metric_ctl)
                        .child(div().flex_1())
                        .child(refresh),
                )
                .child(div().w_full().child(date_picker))
                .into_any_element()
        } else {
            h_flex()
                .gap_2()
                .items_center()
                .pb_2()
                .children(metric_ctl)
                .child(div().flex_1())
                .child(div().w(px(250.)).child(date_picker))
                .child(refresh)
                .into_any_element()
        }
    }

    /// The breakdown table and its tabs.
    fn breakdown(
        &self,
        page: Boxes,
        r: &Value,
        metric: Metric,
        p: &Palette,
        cx: &mut Context<Self>,
    ) -> Boxes {
        let by = self.usage.by;
        let tabs = segmented(
            "usage-by",
            &BY.map(|b| (b.label(), b == by)),
            p,
            cx,
            |this, ix, cx| {
                this.usage.by = BY[ix];
                cx.notify();
            },
        );
        let table = table(r, by, metric, self.narrow, p);
        let page = page.part("Breakdown");
        let page = match self.narrow {
            true => page.child(div().py(px(8.)).child(tabs)),
            false => page.beside(tabs),
        };
        page.child(div().py(px(4.)).child(table))
    }
}

/// A row of choices, one picked; `pick` gets the index clicked.
fn segmented(
    id: &'static str,
    options: &[(&'static str, bool)],
    p: &Palette,
    cx: &mut Context<SettingsView>,
    pick: impl Fn(&mut SettingsView, usize, &mut Context<SettingsView>) + Clone + 'static,
) -> AnyElement {
    let mut row = h_flex()
        .flex_wrap()
        .gap(px(2.))
        .p(px(2.))
        .rounded(px(8.))
        .bg(p.muted);
    for (ix, (label, active)) in options.iter().copied().enumerate() {
        let pick = pick.clone();
        row = row.child(
            div()
                .id(SharedString::from(format!("{id}-{ix}")))
                .px_2p5()
                .py(px(3.))
                .rounded(px(6.))
                .text_xs()
                .cursor_pointer()
                .when(active, |d| {
                    d.bg(p.elevated).text_color(p.foreground).shadow_sm()
                })
                .when(!active, |d| {
                    d.text_color(p.muted_foreground)
                        .hover(|d| d.text_color(p.foreground))
                })
                .says(label)
                .picked(active)
                .child(label)
                .on_click(cx.listener(move |this, _, _, cx| pick(this, ix, cx))),
        );
    }
    row.into_any_element()
}

#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub(super) enum Metric {
    #[default]
    Tokens,
    Cost,
}

impl Metric {
    fn of(self, v: &Value) -> f64 {
        match self {
            Metric::Tokens => n(v, "tokens") as f64,
            Metric::Cost => cost(v).unwrap_or(0.),
        }
    }

    /// The rows that say something of it.
    fn said(self, rows: &Value) -> impl Iterator<Item = &Value> {
        let rows = rows.as_array().into_iter().flatten();
        rows.filter(move |row| self == Metric::Tokens || cost(row).is_some())
    }

    /// Those, biggest first.
    fn ranked(self, rows: &Value) -> Vec<&Value> {
        let mut rows: Vec<&Value> = self.said(rows).collect();
        rows.sort_by(|a, b| self.of(b).total_cmp(&self.of(a)));
        rows
    }

    fn show(self, x: f64) -> String {
        match self {
            Metric::Tokens => count(x as u64),
            Metric::Cost => dollars(x),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub(super) enum By {
    #[default]
    Model,
    Agent,
    Project,
    Thread,
    Day,
}

const BY: [By; 5] = [By::Model, By::Agent, By::Project, By::Thread, By::Day];

impl By {
    fn label(self) -> &'static str {
        match self {
            By::Model => "Model",
            By::Agent => "Agent",
            By::Project => "Project",
            By::Thread => "Thread",
            By::Day => "Day",
        }
    }
}

// -- numbers -----------------------------------------------------------------

/// Days since 1970-01-01.
fn epoch_day(date: chrono::NaiveDate) -> i64 {
    (date - chrono::NaiveDate::default()).num_days()
}

/// "Oct 13 – today", "today", "Nov 3".
fn range_words(r: &Value) -> String {
    let (Some(from), Some(to)) = (r["from_day"].as_i64(), r["to_day"].as_i64()) else {
        return "all time".into();
    };
    let today = r["today"].as_i64().unwrap_or(to);
    match (from, to) {
        (f, t) if f == t && t == today => "today".into(),
        (f, t) if f == t => day_label(f, false),
        (f, t) if t == today => format!("{} – today", day_label(f, false)),
        (f, t) => format!("{} – {}", day_label(f, false), day_label(t, false)),
    }
}

fn n(v: &Value, k: &str) -> u64 {
    v.get(k).and_then(Value::as_u64).unwrap_or(0)
}

fn cost(v: &Value) -> Option<f64> {
    v.get("cost").and_then(Value::as_f64)
}

/// "$3.42", and that nobody was charged that, if so.
fn cost_words(v: &Value) -> Option<String> {
    let cost = dollars(cost(v)?);
    Some(match v["at_rates"] == true {
        true => format!("{cost} at API rates"),
        false => cost,
    })
}

/// Over the costs of `v`.
fn cost_heading(v: &Value) -> &'static str {
    match v["at_rates"] == true {
        true => "At API rates",
        false => "Cost",
    }
}

fn percent(share: f64) -> String {
    match share * 100. {
        x if x > 0. && x < 0.1 => "<0.1%".into(),
        x => format!("{x:.1}%"),
    }
}

/// Local day number (days since the epoch) → "Nov 11".
fn day_label(day: i64, long: bool) -> String {
    let date = chrono::DateTime::from_timestamp(day * 86_400, 0)
        .map(|d| d.date_naive())
        .unwrap_or_default();
    date.format(if long { "%a, %b %-d" } else { "%b %-d" })
        .to_string()
}

fn agent_name(id: &str) -> String {
    match id {
        HarnessId::CLAUDE => "Claude Code".into(),
        HarnessId::CODEX => "Codex".into(),
        HarnessId::OPENCODE => "OpenCode".into(),
        HarnessId::ANTIGRAVITY => "Antigravity".into(),
        HarnessId::KIRO => "Kiro".into(),
        HarnessId::COPILOT => "GitHub Copilot".into(),
        other => other.to_owned(),
    }
}

/// Each agent's colour, the same wherever it shows (never by rank).
fn agent_color(id: &str, p: &Palette) -> Hsla {
    let hex = |h: u32| Hsla::from(gpui_kit::rgb(h));
    match id {
        HarnessId::CLAUDE => hex(0xD97757),
        HarnessId::CODEX => p.foreground.opacity(0.85),
        HarnessId::OPENCODE => hex(0x5B9BD5),
        HarnessId::ANTIGRAVITY => hex(0x4285F4),
        _ => p.muted_foreground,
    }
}

// -- pieces ------------------------------------------------------------------

/// "1 turn" / "2 turns".
fn turn_phrase(turns: u64) -> String {
    match turns {
        1 => "1 turn".to_owned(),
        n => format!("{n} turns"),
    }
}

/// How daily bars sit in the chart: a lone bar stays a bar, not a wall.
#[derive(Debug, Clone, Copy, PartialEq)]
struct DayBars {
    cap: Option<f32>,
    centered: bool,
}

fn day_bars(count: usize) -> DayBars {
    match count {
        0 | 1 => DayBars {
            cap: Some(40.),
            centered: true,
        },
        2 | 3 => DayBars {
            cap: Some(72.),
            centered: true,
        },
        _ => DayBars {
            cap: None,
            centered: false,
        },
    }
}

/// `All agents` cumulative usage, all time, from `token_totals.all` (PR 44).
fn all_agents_summary(r: &Value, p: &Palette) -> AnyElement {
    let Some(totals) = crate::usage_totals::Cumulative::parse(r) else {
        return div().into_any_element();
    };
    let breakdown = totals.summary_line();
    let models = totals.models.iter().take(4).map(|model| {
        h_flex()
            .w_full()
            .gap_2()
            .items_center()
            .text_xs()
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .text_color(p.muted_foreground)
                    .child(format!("{} · {}", agent_name(&model.agent), model.model)),
            )
            .child(div().flex_1())
            .child(
                div()
                    .flex_none()
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(p.foreground)
                    .child(count(model.total)),
            )
    });
    let unreported = (totals.unreported_turns > 0).then(|| {
        let turns = if totals.unreported_turns == 1 {
            "1 turn didn\u{2019}t report tokens.".to_owned()
        } else {
            format!(
                "{} turns didn\u{2019}t report tokens.",
                totals.unreported_turns
            )
        };
        div().text_xs().text_color(p.faint_foreground).child(turns)
    });
    v_flex()
        .w_full()
        .gap_1()
        .pt_2()
        .child(
            h_flex()
                .gap_2()
                .items_baseline()
                .child(
                    div()
                        .text_xs()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(p.muted_foreground)
                        .child("All agents"),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(p.faint_foreground)
                        .child("All time across every agent"),
                ),
        )
        .child(
            div()
                .text_lg()
                .font_weight(FontWeight::SEMIBOLD)
                .child(count(totals.total)),
        )
        .when(!breakdown.is_empty(), |d| {
            d.child(
                div()
                    .text_xs()
                    .text_color(p.muted_foreground)
                    .child(breakdown),
            )
        })
        .children(unreported)
        .children(models)
        .into_any_element()
}

/// The total in big, then each agent: its threads, share and the other
/// measure.
fn hero(r: &Value, metric: Metric, range: &str, narrow: bool, p: &Palette) -> AnyElement {
    let all = &r["range"];
    let total = metric.of(all);
    let mut note = format!(
        "{} · {} · {range}",
        match n(r, "threads") {
            1 => "1 thread".to_owned(),
            k => format!("{k} threads"),
        },
        turn_phrase(n(all, "turns"))
    );
    if metric == Metric::Cost && all["at_rates"] == true {
        note.push_str(" · at API rates");
    }
    let mut agents = v_flex().gap_3().pt_4();
    for a in metric.ranked(&r["agents"]) {
        let id = a["key"].as_str().unwrap_or_default();
        let share = if total > 0. { metric.of(a) / total } else { 0. };
        let other = match metric {
            Metric::Tokens => cost_words(a),
            Metric::Cost => Some(format!("{} tokens", count(n(a, "tokens")))),
        };
        let what = match metric {
            Metric::Tokens => "tokens",
            Metric::Cost => "cost",
        };
        let threads_text = match n(a, "threads") {
            1 => "1 thread".to_owned(),
            k => format!("{k} threads"),
        };
        let mut parts = Vec::new();
        if narrow {
            parts.push(threads_text.clone());
        }
        parts.push(format!("{} of {what}", percent(share)));
        parts.extend(other);
        let sub = parts.join(" · ");
        agents = agents.child(
            v_flex()
                .w_full()
                .min_w_0()
                .gap_0p5()
                .child(
                    h_flex()
                        .w_full()
                        .min_w_0()
                        .gap_2()
                        .items_center()
                        .child(
                            div()
                                .flex_none()
                                .size(px(8.))
                                .rounded_full()
                                .bg(agent_color(id, p)),
                        )
                        .child(
                            div()
                                .flex_none()
                                .child(crate::brand::agent_logo(id, px(14.), p)),
                        )
                        .child(div().min_w_0().truncate().text_sm().child(agent_name(id)))
                        .when(!narrow, |d| {
                            d.child(
                                div()
                                    .flex_none()
                                    .text_xs()
                                    .text_color(p.faint_foreground)
                                    .child(threads_text),
                            )
                        })
                        .child(div().flex_1())
                        .child(
                            div()
                                .flex_none()
                                .text_sm()
                                .font_weight(FontWeight::MEDIUM)
                                .child(metric.show(metric.of(a))),
                        ),
                )
                .child(
                    div()
                        .pl(px(16.))
                        .text_xs()
                        .text_color(p.muted_foreground)
                        .child(sub),
                ),
        );
    }
    v_flex()
        .w_full()
        .min_w_0()
        .child(
            div()
                .text_3xl()
                .font_weight(FontWeight::SEMIBOLD)
                .child(metric.show(total)),
        )
        .child(div().text_xs().text_color(p.muted_foreground).child(note))
        .child(agents)
        .into_any_element()
}

/// A round number just above `x` for the top of an axis: 1, 2 or 5 × 10ⁿ.
fn nice_ceiling(x: f64) -> f64 {
    if x <= 0. {
        return 1.;
    }
    let base = 10f64.powf(x.log10().floor());
    [1., 2., 5., 10.]
        .iter()
        .map(|m| m * base)
        .find(|v| *v >= x)
        .unwrap_or(10. * base)
}

/// Daily (or weekly) bars, each stacked by agent, on a light grid.
fn day_chart(r: &Value, metric: Metric, p: &Palette) -> AnyElement {
    let days = r["days"].as_array().cloned().unwrap_or_default();
    let weekly = days.first().and_then(|d| d["span"].as_i64()) == Some(7);
    let title = match (metric, weekly) {
        (Metric::Tokens, false) => "Daily processed tokens",
        (Metric::Tokens, true) => "Weekly processed tokens",
        (Metric::Cost, false) => "Daily cost",
        (Metric::Cost, true) => "Weekly cost",
    };
    // Agents bottom to top, in the order of the list above.
    let order: Vec<String> = r["agents"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|a| a["key"].as_str().map(str::to_owned))
        .collect();
    let peak = days.iter().map(|d| metric.of(d)).fold(0., f64::max);
    let top = nice_ceiling(peak);
    let height = 150.;
    let today = r["today"].as_i64().unwrap_or(0);
    let layout = day_bars(days.len());
    let mut bars = h_flex()
        .size_full()
        .gap(px(2.))
        .items_end()
        .when(layout.centered, |d| d.justify_center());
    for (ix, d) in days.iter().enumerate() {
        let day = d["day"].as_i64().unwrap_or(0);
        let when = if weekly {
            format!("Week of {}", day_label(day, false))
        } else {
            day_label(day, true)
        };
        let mut tip = format!("{when}\n{} tokens", count(n(d, "tokens")));
        if let Some(cost) = cost_words(d) {
            tip.push_str(&format!(" · {cost}"));
        }
        tip.push_str(&format!(" · {}", turn_phrase(n(d, "turns"))));
        for id in &order {
            let a = &d["agents"][id];
            if metric.of(a) > 0. {
                tip.push_str(&format!(
                    "\n{}: {}",
                    agent_name(id),
                    metric.show(metric.of(a))
                ));
            }
        }
        let mut stack = v_flex().w_full().flex_col_reverse();
        for id in &order {
            let v = metric.of(&d["agents"][id]);
            if v > 0. {
                stack = stack.child(
                    div()
                        .w_full()
                        .h(px(((v / top).min(1.) as f32 * height).max(1.)))
                        .bg(agent_color(id, p)),
                );
            }
        }
        let span = d["span"].as_i64().unwrap_or(1);
        let current = (day..day + span).contains(&today);
        bars = bars.child(
            div()
                .id(SharedString::from(format!("usage-day-{ix}")))
                .flex_1()
                .when_some(layout.cap, |d, cap| d.max_w(px(cap)))
                .h_full()
                .flex()
                .items_end()
                // The whole column takes the hover, not just the bar.
                .hover(|d| d.bg(p.hover))
                .rounded_t(px(4.))
                .child(
                    stack
                        .rounded_t(px(4.))
                        .overflow_hidden()
                        .when(!current, |d| d.opacity(0.85)),
                )
                .tooltip(move |window, cx| {
                    gpui_kit::component::tooltip::Tooltip::new(tip.clone()).build(window, cx)
                }),
        );
    }
    // Grid lines at 0, ½ and the top, labelled.
    let grid = v_flex()
        .absolute()
        .inset_0()
        .justify_between()
        .children([top, top / 2.].map(|v| {
            h_flex()
                .gap_2()
                .items_center()
                .child(div().h(px(1.)).flex_1().bg(p.border.opacity(0.5)))
                .child(
                    div()
                        .w(px(52.))
                        .text_xs()
                        .text_color(p.faint_foreground)
                        .child(metric.show(v)),
                )
        }))
        .child(div().h(px(1.)));
    let first = days.first().and_then(|d| d["day"].as_i64());
    let last = days.last().and_then(|d| d["day"].as_i64());
    let to = r["to_day"].as_i64();
    v_flex()
        .gap_1()
        .pt_6()
        .child(
            div()
                .text_sm()
                .font_weight(FontWeight::SEMIBOLD)
                .child(title),
        )
        .child(
            div().relative().h(px(height)).mt_2().child(grid).child(
                div()
                    .absolute()
                    .inset_0()
                    .mr(px(60.))
                    .border_b_1()
                    .border_color(p.border)
                    .child(bars),
            ),
        )
        .child(
            h_flex()
                .mr(px(60.))
                .text_xs()
                .text_color(p.faint_foreground)
                .child(div().flex_1().children(first.map(|d| day_label(d, false))))
                .children(last.map(|d| match to {
                    Some(to) if to == today && d + 7 > to => "Today".to_owned(),
                    _ => day_label(d, false),
                })),
        )
        .into_any_element()
}

/// Processed, cached, uncached, output; and the cost that was said.
fn totals(range: &Value, narrow: bool, p: &Palette) -> AnyElement {
    let cell = |label: &str, value: String| {
        v_flex()
            .min_w_0()
            .gap_0p5()
            .child(
                div()
                    .text_xs()
                    .text_color(p.muted_foreground)
                    .child(label.to_owned()),
            )
            .child(div().text_lg().child(value))
    };
    div()
        .grid()
        .grid_cols(if narrow { 2 } else { 3 })
        .gap_x_4()
        .gap_y_3()
        .pt_1()
        .child(cell("Processed tokens", count(n(range, "tokens"))))
        .child(cell("Cached input", count(n(range, "cache_read"))))
        .child(cell("Uncached input", count(n(range, "input"))))
        .child(cell("Output", count(n(range, "output"))))
        .children(cost(range).map(|c| cell(cost_heading(range), dollars(c))))
        .into_any_element()
}

/// One bar split by token type (2 px apart), with a legend.
fn by_type(range: &Value, p: &Palette) -> AnyElement {
    let kinds = [
        ("Input", "input", p.accent.opacity(0.45)),
        ("Cache read", "cache_read", p.accent.opacity(0.75)),
        ("Cache write", "cache_write", p.info),
        ("Output", "output", p.foreground.opacity(0.85)),
    ];
    let counts = kinds.iter().map(|(_, k, _)| n(range, k));
    let all = counts.fold(0, u64::saturating_add);
    if all == 0 {
        return div()
            .py_2()
            .text_sm()
            .text_color(p.muted_foreground)
            .child("Nothing in this range.")
            .into_any_element();
    }
    let mut bar = h_flex().h(px(10.)).w_full().gap(px(2.));
    let mut legend = h_flex().flex_wrap().gap_x_4().gap_y_1().pt_2();
    for (label, key, color) in kinds {
        let v = n(range, key);
        let share = v as f64 / all as f64;
        if v > 0 {
            bar = bar.child(
                div()
                    .h_full()
                    .rounded(px(3.))
                    .flex_basis(px(0.))
                    .flex_grow(share as f32)
                    .min_w(px(3.))
                    .bg(color),
            );
        }
        legend = legend.child(
            h_flex()
                .gap_1p5()
                .items_center()
                .text_xs()
                .child(div().size(px(8.)).rounded(px(2.)).bg(color))
                .child(div().text_color(p.muted_foreground).child(label))
                .child(count(v))
                .child(div().text_color(p.faint_foreground).child(percent(share))),
        );
    }
    v_flex().pt_1().child(bar).child(legend).into_any_element()
}

/// Rows of # · name (its share underneath) · cost · share · tokens.
fn table(r: &Value, by: By, metric: Metric, narrow: bool, p: &Palette) -> AnyElement {
    let of = match by {
        By::Model => "models",
        By::Agent => "agents",
        By::Project => "projects",
        By::Thread => "top_threads",
        By::Day => "days",
    };
    let rows: Vec<&Value> = if by == By::Day {
        // Latest first, days that had any.
        let days = metric.said(&r[of]).filter(|d| n(d, "turns") > 0);
        let mut days: Vec<&Value> = days.collect();
        days.reverse();
        days
    } else {
        metric.ranked(&r[of])
    };
    if rows.is_empty() {
        return div()
            .py_2()
            .text_sm()
            .text_color(p.muted_foreground)
            .child("Nothing in this range.")
            .into_any_element();
    }
    let has_cost = cost(&r["range"]).is_some();
    let total = metric.of(&r["range"]).max(f64::EPSILON);
    let top = rows
        .iter()
        .map(|row| metric.of(row))
        .fold(0., f64::max)
        .max(f64::EPSILON);
    let num = |w: f32, text: String, color| {
        div()
            .w(px(w))
            .flex_none()
            .flex()
            .justify_end()
            .text_color(color)
            .child(text)
    };
    let mut list = v_flex().pt_1();
    if !narrow {
        list = list.child(
            h_flex()
                .gap_3()
                .pb_1p5()
                .border_b_1()
                .border_color(p.border)
                .text_xs()
                .text_color(p.muted_foreground)
                .child(div().w(px(20.)).child("#"))
                .child(div().flex_1().child(by.label()))
                .when(has_cost, |d| {
                    d.child(num(
                        80.,
                        cost_heading(&r["range"]).into(),
                        p.muted_foreground,
                    ))
                })
                .child(num(56., "Share".into(), p.muted_foreground))
                .child(num(64., "Tokens".into(), p.muted_foreground)),
        );
    }
    for (ix, row) in rows.iter().enumerate() {
        let key = row["key"].as_str().unwrap_or_default();
        let (agent, name, sub) = match by {
            By::Agent => (Some(key.to_owned()), agent_name(key), None),
            By::Model => {
                let agent = row["agent"].as_str().unwrap_or_default();
                let model = row["model"].as_str().unwrap_or_default();
                let name = if model == "default" {
                    format!("{} default", agent_name(agent))
                } else {
                    model.to_owned()
                };
                (Some(agent.to_owned()), name, None)
            }
            By::Project => (
                None,
                row["name"]
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .unwrap_or("Removed project")
                    .to_owned(),
                None,
            ),
            By::Thread => (
                row["agent"].as_str().map(str::to_owned),
                row["title"].as_str().unwrap_or_default().to_owned(),
                row["project"].as_str().map(str::to_owned),
            ),
            By::Day => {
                let day = row["day"].as_i64().unwrap_or(0);
                let name = match row["span"].as_i64() {
                    Some(7) => format!("Week of {}", day_label(day, false)),
                    _ => day_label(day, true),
                };
                (None, name, None)
            }
        };
        let value = metric.of(row);
        let color = agent.as_deref().map_or(p.accent, |a| agent_color(a, p));
        let cost_str = cost(row).map(dollars);
        let share_str = percent(value / total);
        let tok_str = count(n(row, "tokens"));
        if narrow {
            let (primary, secondary) = match metric {
                Metric::Tokens => (tok_str, cost_str),
                Metric::Cost => (cost_str.unwrap_or_default(), Some(tok_str)),
            };
            let secondary = secondary.map_or_else(
                || share_str.clone(),
                |other| format!("{other} · {share_str}"),
            );
            list = list.child(
                v_flex()
                    .w_full()
                    .min_w_0()
                    .gap_1()
                    .py_2()
                    .border_b_1()
                    .border_color(p.border.opacity(0.6))
                    .child(
                        h_flex()
                            .w_full()
                            .min_w_0()
                            .gap_2()
                            .items_center()
                            .text_sm()
                            .child(
                                div()
                                    .flex_none()
                                    .text_xs()
                                    .text_color(p.faint_foreground)
                                    .child(format!("{}.", ix + 1)),
                            )
                            .children(agent.as_deref().map(|a| {
                                div()
                                    .flex_none()
                                    .child(crate::brand::agent_logo(a, px(13.), p))
                            }))
                            .child(div().flex_1().min_w_0().truncate().child(name))
                            .child(
                                div()
                                    .flex_none()
                                    .font_weight(FontWeight::MEDIUM)
                                    .child(primary),
                            ),
                    )
                    .child(
                        h_flex()
                            .w_full()
                            .min_w_0()
                            .gap_2()
                            .items_center()
                            .text_xs()
                            .text_color(p.muted_foreground)
                            .when_some(sub, |d, s| {
                                d.child(
                                    div()
                                        .min_w_0()
                                        .truncate()
                                        .text_color(p.faint_foreground)
                                        .child(s),
                                )
                            })
                            .child(div().flex_1())
                            .child(div().flex_none().child(secondary)),
                    )
                    .child(
                        div().h(px(2.)).w_full().child(
                            div()
                                .h_full()
                                .rounded_full()
                                .w(relative((value / top) as f32))
                                .bg(color),
                        ),
                    ),
            );
        } else {
            list = list.child(
                h_flex()
                    .gap_3()
                    .items_center()
                    .py_2()
                    .border_b_1()
                    .border_color(p.border.opacity(0.6))
                    .text_sm()
                    .child(
                        div()
                            .w(px(20.))
                            .text_color(p.faint_foreground)
                            .child((ix + 1).to_string()),
                    )
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .gap_1()
                            .child(
                                h_flex()
                                    .gap_2()
                                    .items_center()
                                    .min_w_0()
                                    .children(
                                        agent
                                            .as_deref()
                                            .map(|a| crate::brand::agent_logo(a, px(13.), p)),
                                    )
                                    .child(div().min_w_0().truncate().child(name))
                                    .children(sub.map(|s| {
                                        div()
                                            .flex_none()
                                            .text_xs()
                                            .text_color(p.faint_foreground)
                                            .child(s)
                                    })),
                            )
                            // Its share, as a line under the name.
                            .child(
                                div().h(px(2.)).w_full().child(
                                    div()
                                        .h_full()
                                        .rounded_full()
                                        .w(relative((value / top) as f32 * 0.6))
                                        .bg(color),
                                ),
                            ),
                    )
                    .when(has_cost, |d| {
                        d.child(num(80., cost_str.unwrap_or_default(), p.foreground))
                    })
                    .child(num(56., share_str, p.muted_foreground))
                    .child(num(64., tok_str, p.foreground)),
            );
        }
    }
    list.into_any_element()
}

fn limits_card(agent: &str, name: &str, state: Limits<'_>, p: &Palette) -> AnyElement {
    let (plan, body): (Option<String>, Vec<AnyElement>) = match state {
        Limits::Unavailable => (
            None,
            vec![
                div()
                    .text_sm()
                    .text_color(p.muted_foreground)
                    .child(format!("{name} isn't installed or is turned off."))
                    .into_any_element(),
            ],
        ),
        Limits::Asking => (
            None,
            vec![
                h_flex()
                    .gap_2()
                    .text_sm()
                    .text_color(p.muted_foreground)
                    .child(Spinner::new().xsmall().color(p.muted_foreground))
                    .child("Asking the agent…")
                    .into_any_element(),
            ],
        ),
        Limits::Failed(why) => (
            None,
            vec![
                div()
                    .text_sm()
                    .text_color(p.muted_foreground)
                    .child(why.to_owned())
                    .into_any_element(),
            ],
        ),
        Limits::Ready(info) => {
            let (plan, rows) = crate::info_cards::plan_limits(info, p);
            let rows = if rows.is_empty() {
                let go = aere_limits::opencode::go_plan(info);
                let why = match go {
                    Some(go) if go.has_account => "No Go plan.",
                    Some(_) => SIGN_IN_TO_OPENCODE,
                    None => "This sign-in has no plan limits to show (an API key pays per token).",
                };
                vec![
                    div()
                        .text_sm()
                        .text_color(p.muted_foreground)
                        .child(why)
                        .into_any_element(),
                ]
            } else {
                rows
            };
            (plan, rows)
        }
    };
    v_flex()
        .w_full()
        .min_w_0()
        .overflow_hidden()
        .py(px(10.))
        .gap_1()
        .child(
            h_flex()
                .w_full()
                .min_w_0()
                .gap_2()
                .items_center()
                .pb_1()
                .child(
                    div()
                        .flex_none()
                        .child(crate::brand::agent_logo(agent, px(14.), p)),
                )
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .text_sm()
                        .font_weight(FontWeight::MEDIUM)
                        .child(name.to_owned()),
                )
                .children(plan.map(|plan| {
                    div()
                        .flex_none()
                        .px_1p5()
                        .rounded(px(5.))
                        .bg(p.accent_soft)
                        .text_xs()
                        .text_color(p.accent)
                        .child(plan)
                })),
        )
        .children(body)
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn turns_read_as_one_or_many() {
        assert_eq!(turn_phrase(0), "0 turns");
        assert_eq!(turn_phrase(1), "1 turn");
        assert_eq!(turn_phrase(2), "2 turns");
    }

    #[test]
    fn a_lone_day_stays_a_centered_bar() {
        let one = day_bars(1);
        assert_eq!(
            one,
            DayBars {
                cap: Some(40.),
                centered: true
            }
        );
        assert!(one.cap.unwrap_or(0.) < 60.);
        assert_eq!(
            day_bars(2),
            DayBars {
                cap: Some(72.),
                centered: true
            }
        );
        assert_eq!(
            day_bars(30),
            DayBars {
                cap: None,
                centered: false
            }
        );
    }

    #[test]
    fn all_agents_breakdown_does_not_say_the_total_again() {
        let report = json!({
            "token_totals": {
                "all": {
                    "total": 21,
                    "input": 9,
                    "output": 3,
                    "cacheRead": 9,
                    "thought": 0,
                    "unreportedTurns": 0,
                    "byModel": []
                }
            }
        });
        let totals = crate::usage_totals::Cumulative::parse(&report).unwrap();
        let line = totals.summary_line();
        assert_eq!(line, "9 cached \u{b7} 9 input \u{b7} 3 output");
        assert!(!line.contains("21 tokens"));
    }
}
