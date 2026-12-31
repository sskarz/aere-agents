// Changed for Aere Agents: new here.
//! Concentric Twin Rings plan usage indicator (`a3` Option A, matching `aere-browser` PR 525).
//!
//! Kept inside Apache-2.0 `loft-ui` as new Aere-authored code operating on plain meter values
//! so this feature adds no new GPL API surface from `loft-ui` into `aere-limits`. Per
//! `docs/rules.md`, `loft-ui` itself remains Apache-2.0 while intentionally linking existing
//! `aere-*` GPL-3.0-only crates inside the combined GPL-3.0-only app.
//!
//! Pure, clock-free state selection: outer ring = 5-hour window, inner ring = weekly window,
//! single-ring fallback when only one window applies, context-usage fallback when no plan meter
//! exists, and tightest/reached allowance priority. An expired nonnumeric (text-only) meter is
//! skipped even with a stale `is_reached = true` so the indicator never fabricates a `0%` ring.

/// Visual tone for a ring or usage readout, ordered from calmest to most urgent.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) enum Tone {
    Calm,
    Low,
    Out,
}

impl Tone {
    /// Calm up to 80%, low/warning from 80%, out/danger from 95% (or when explicitly reached).
    pub fn of(fraction: f32, is_reached: bool) -> Self {
        if is_reached || fraction >= 0.95 {
            Self::Out
        } else if fraction >= 0.80 {
            Self::Low
        } else {
            Self::Calm
        }
    }
}

/// Logical window bucket for twin-ring placement.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum WindowKind {
    FiveHour,
    Weekly,
    Other,
}

/// Normalized plan meter fed into [`UsageIndicator::make`].
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct MeterInput {
    pub id: String,
    pub name: String,
    /// Used fraction in `0.0..=1.0`, or `None` for nonnumeric/text-only meters.
    pub used: Option<f32>,
    pub is_reached: bool,
    /// Reset timestamp in milliseconds since Unix epoch.
    pub resets_at_ms: Option<i64>,
}

impl MeterInput {
    /// Whether this meter's window has reset at or before `now_ms`.
    pub fn is_over(&self, now_ms: i64) -> bool {
        self.resets_at_ms.is_some_and(|at| at <= now_ms)
    }
}

/// One resolved usage window chosen for display in the indicator.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct RingWindow {
    pub kind: WindowKind,
    pub label: String,
    pub short_label: String,
    pub fraction: f32,
    pub is_reached: bool,
}

impl RingWindow {
    pub fn tone(&self) -> Tone {
        Tone::of(self.fraction, self.is_reached)
    }
}

/// Render parameters for a single concentric ring arc.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Ring {
    pub fraction: f32,
    pub tone: Tone,
}

/// Display mode for the header indicator.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum IndicatorMode {
    Dual {
        outer: RingWindow,
        inner: RingWindow,
    },
    Single(RingWindow),
    Context(f32),
    None,
}

/// Computed indicator driving ring geometry, primary readout, tone, reset scheduling, and
/// accessibility text.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct UsageIndicator {
    pub mode: IndicatorMode,
}

impl Default for UsageIndicator {
    fn default() -> Self {
        Self {
            mode: IndicatorMode::None,
        }
    }
}

fn clamp01(value: f32) -> f32 {
    if value.is_nan() {
        0.0
    } else {
        value.clamp(0.0, 1.0)
    }
}

fn urgency_key(window: &RingWindow) -> (Tone, u8, f32) {
    (window.tone(), u8::from(window.is_reached), window.fraction)
}

fn urgency_gt(a: &RingWindow, b: &RingWindow) -> bool {
    let (ta, ra, fa) = urgency_key(a);
    let (tb, rb, fb) = urgency_key(b);
    ta > tb || (ta == tb && (ra > rb || (ra == rb && fa.total_cmp(&fb).is_gt())))
}

fn tightest(current: Option<RingWindow>, candidate: RingWindow) -> RingWindow {
    match current {
        Some(existing) if !urgency_gt(&candidate, &existing) => existing,
        _ => candidate,
    }
}

fn classify(id: &str, name: &str) -> (WindowKind, String) {
    let lower_id = id.to_ascii_lowercase();
    let lower_name = name.to_ascii_lowercase();
    let both = format!("{lower_id} {lower_name}");
    if lower_id == "rolling"
        || lower_id == "5h"
        || both.contains("5-hour")
        || both.contains("5 hour")
        || both.contains("five-hour")
        || both.contains("five hour")
        || both.contains("five_hour")
    {
        return (WindowKind::FiveHour, "5-hour".to_owned());
    }
    if lower_id == "week"
        || lower_id == "7d"
        || both.contains("weekly")
        || both.contains("7-day")
        || both.contains("7 day")
        || both.contains("seven-day")
        || both.contains("seven day")
        || both.contains("seven_day")
    {
        return (WindowKind::Weekly, "weekly".to_owned());
    }
    let trimmed = name.trim();
    let short = if let Some(base) = trimmed
        .len()
        .checked_sub(" limit".len())
        .filter(|_| trimmed.to_ascii_lowercase().ends_with(" limit"))
        .map(|end| trimmed[..end].trim())
    {
        if base.is_empty() {
            "limit".to_owned()
        } else {
            base.to_lowercase()
        }
    } else if !trimmed.is_empty() {
        trimmed.to_lowercase()
    } else {
        "limit".to_owned()
    };
    (WindowKind::Other, short)
}

fn spoken(window: &RingWindow) -> String {
    if window.is_reached && window.fraction < 1.0 {
        "limit reached".to_owned()
    } else {
        percent(window.fraction)
    }
}

fn capitalized(text: &str) -> String {
    let mut chars = text.chars();
    let Some(first) = chars.next() else {
        return String::new();
    };
    first.to_uppercase().chain(chars).collect()
}

/// "42%". Something is never "0%", and never "100%" before it is.
pub(crate) fn percent(share: f32) -> String {
    let value = f64::from(share.min(9.99)) * 100.0;
    match value {
        v if v > 0.0 && v < 1.0 => "<1%".to_owned(),
        v if (99.0..100.0).contains(&v) => "99%".to_owned(),
        v => format!("{}%", v.round() as i64),
    }
}

impl UsageIndicator {
    /// Builds the indicator from plan limit meters and the chat's optional context fraction
    /// (`0.0..=1.0`) evaluated at `now_ms`.
    pub fn make(meters: &[MeterInput], context_fraction: Option<f32>, now_ms: i64) -> Self {
        let mut five_hour: Option<RingWindow> = None;
        let mut weekly: Option<RingWindow> = None;
        let mut other: Option<RingWindow> = None;

        for meter in meters {
            let over = meter.is_over(now_ms);
            let (fraction, is_reached) = if over {
                // Only numeric percentage meters reset to a 0% ring; an expired nonnumeric
                // meter is skipped so we never fabricate a 0% ring from stale state.
                if meter.used.is_none() {
                    continue;
                }
                (0.0, false)
            } else if let Some(used) = meter.used {
                (clamp01(used), meter.is_reached)
            } else if meter.is_reached {
                (1.0, true)
            } else {
                continue;
            };
            let (kind, short_label) = classify(&meter.id, &meter.name);
            let candidate = RingWindow {
                kind,
                label: meter.name.clone(),
                short_label,
                fraction,
                is_reached,
            };
            match candidate.kind {
                WindowKind::FiveHour => five_hour = Some(tightest(five_hour, candidate)),
                WindowKind::Weekly => weekly = Some(tightest(weekly, candidate)),
                WindowKind::Other => other = Some(tightest(other, candidate)),
            }
        }

        let mode = match (five_hour, weekly) {
            (Some(outer), Some(inner)) => {
                // Promote another percentage allowance (e.g. monthly) only when it is
                // warning/exhausted and strictly tighter than both twin windows.
                let twin_tightest = if urgency_gt(&inner, &outer) {
                    &inner
                } else {
                    &outer
                };
                if let Some(alt) = other
                    && alt.tone() != Tone::Calm
                    && urgency_gt(&alt, twin_tightest)
                {
                    IndicatorMode::Single(alt)
                } else {
                    IndicatorMode::Dual { outer, inner }
                }
            }
            (Some(main), None) | (None, Some(main)) => {
                if let Some(alt) = other
                    && alt.tone() != Tone::Calm
                    && urgency_gt(&alt, &main)
                {
                    IndicatorMode::Single(alt)
                } else {
                    IndicatorMode::Single(main)
                }
            }
            (None, None) => {
                if let Some(alt) = other {
                    IndicatorMode::Single(alt)
                } else if let Some(context) = context_fraction {
                    IndicatorMode::Context(clamp01(context))
                } else {
                    IndicatorMode::None
                }
            }
        };

        Self { mode }
    }

    /// Earliest future reset timestamp among numeric/reached plan meters after `now_ms`.
    pub fn next_reset_ms(meters: &[MeterInput], after_ms: i64) -> Option<i64> {
        meters
            .iter()
            .filter(|m| m.used.is_some() || m.is_reached)
            .filter_map(|m| m.resets_at_ms)
            .filter(|&at| at > after_ms)
            .min()
    }

    /// Whether the numeric readout switches from the outer 5-hour window to the inner weekly
    /// window.
    pub fn shows_inner_as_primary(outer: &RingWindow, inner: &RingWindow) -> bool {
        inner.tone() != Tone::Calm && urgency_gt(inner, outer)
    }

    #[cfg(test)]
    pub fn is_dual(&self) -> bool {
        matches!(self.mode, IndicatorMode::Dual { .. })
    }

    pub fn has_value(&self) -> bool {
        !matches!(self.mode, IndicatorMode::None)
    }

    pub fn outer_ring(&self) -> Option<Ring> {
        match &self.mode {
            IndicatorMode::Dual { outer, .. } => Some(Ring {
                fraction: outer.fraction,
                tone: outer.tone(),
            }),
            IndicatorMode::Single(window) => Some(Ring {
                fraction: window.fraction,
                tone: window.tone(),
            }),
            IndicatorMode::Context(fraction) => Some(Ring {
                fraction: *fraction,
                tone: Tone::of(*fraction, false),
            }),
            IndicatorMode::None => None,
        }
    }

    pub fn inner_ring(&self) -> Option<Ring> {
        match &self.mode {
            IndicatorMode::Dual { inner, .. } => Some(Ring {
                fraction: inner.fraction,
                tone: inner.tone(),
            }),
            _ => None,
        }
    }

    pub fn primary_fraction(&self) -> Option<f32> {
        match &self.mode {
            IndicatorMode::Dual { outer, inner } => {
                if Self::shows_inner_as_primary(outer, inner) {
                    Some(inner.fraction)
                } else {
                    Some(outer.fraction)
                }
            }
            IndicatorMode::Single(window) => Some(window.fraction),
            IndicatorMode::Context(fraction) => Some(*fraction),
            IndicatorMode::None => None,
        }
    }

    pub fn primary_tone(&self) -> Tone {
        match &self.mode {
            IndicatorMode::Dual { outer, inner } => {
                if Self::shows_inner_as_primary(outer, inner) {
                    inner.tone()
                } else {
                    outer.tone()
                }
            }
            IndicatorMode::Single(window) => window.tone(),
            IndicatorMode::Context(fraction) => Tone::of(*fraction, false),
            IndicatorMode::None => Tone::Calm,
        }
    }

    /// Short readout next to the ring ("28%", "91%", or "Usage" when nothing numeric is known).
    pub fn label_text(&self) -> String {
        self.primary_fraction()
            .map_or_else(|| "Usage".to_owned(), percent)
    }

    /// Concise screen-reader value describing every shown window.
    pub fn accessibility_value(&self) -> String {
        match &self.mode {
            IndicatorMode::Dual { outer, inner } => format!(
                "{} {}, {} {}",
                capitalized(&outer.short_label),
                spoken(outer),
                inner.short_label,
                spoken(inner)
            ),
            IndicatorMode::Single(window) => {
                format!("{} {}", capitalized(&window.short_label), spoken(window))
            }
            IndicatorMode::Context(fraction) => format!("{} full", percent(*fraction)),
            IndicatorMode::None => "Usage".to_owned(),
        }
    }

    pub fn tooltip(&self, context_fraction: Option<f32>) -> String {
        match &self.mode {
            IndicatorMode::Dual { .. } | IndicatorMode::Single(_) => match context_fraction {
                Some(context) => format!(
                    "{} \u{b7} Context {}",
                    self.accessibility_value(),
                    percent(clamp01(context))
                ),
                None => self.accessibility_value(),
            },
            IndicatorMode::Context(fraction) => {
                format!("Context {} full", percent(*fraction))
            }
            IndicatorMode::None => "How full this chat is, and your limits".to_owned(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn meter(
        id: &str,
        name: &str,
        used: Option<f32>,
        is_reached: bool,
        resets_at_ms: Option<i64>,
    ) -> MeterInput {
        MeterInput {
            id: id.to_owned(),
            name: name.to_owned(),
            used,
            is_reached,
            resets_at_ms,
        }
    }

    #[test]
    fn twin_rings_show_five_hour_outer_and_weekly_inner() {
        let meters = [
            meter("rolling", "5-hour limit", Some(0.28), false, Some(2000)),
            meter("weekly", "Weekly limit", Some(0.62), false, Some(9000)),
        ];
        let ind = UsageIndicator::make(&meters, Some(0.41), 1000);
        assert!(ind.is_dual());
        assert_eq!(ind.outer_ring().unwrap().fraction, 0.28);
        assert_eq!(ind.inner_ring().unwrap().fraction, 0.62);
        assert_eq!(ind.primary_fraction(), Some(0.28));
        assert_eq!(ind.primary_tone(), Tone::Calm);
        assert_eq!(ind.label_text(), "28%");
        assert_eq!(ind.accessibility_value(), "5-hour 28%, weekly 62%");
        assert_eq!(
            ind.tooltip(Some(0.41)),
            "5-hour 28%, weekly 62% \u{b7} Context 41%"
        );
    }

    #[test]
    fn warning_or_reached_weekly_surfaces_over_calm_five_hour() {
        let meters = [
            meter("5h", "5-hour limit", Some(0.12), false, Some(5000)),
            meter("7d", "Weekly limit", Some(0.91), false, Some(9000)),
        ];
        let ind = UsageIndicator::make(&meters, None, 1000);
        assert!(ind.is_dual());
        assert_eq!(ind.primary_fraction(), Some(0.91));
        assert_eq!(ind.primary_tone(), Tone::Low);
        assert_eq!(ind.label_text(), "91%");

        let reached = [
            meter("5h", "5-hour limit", Some(0.15), false, Some(5000)),
            meter("7d", "Weekly limit", Some(0.97), true, Some(9000)),
        ];
        let ind = UsageIndicator::make(&reached, None, 1000);
        assert!(ind.is_dual());
        assert_eq!(ind.primary_fraction(), Some(0.97));
        assert_eq!(ind.primary_tone(), Tone::Out);
        assert_eq!(
            ind.accessibility_value(),
            "5-hour 15%, weekly limit reached"
        );
    }

    #[test]
    fn tighter_other_window_promotes_only_when_warning_or_out() {
        let calm_monthly = [
            meter("5h", "5-hour limit", Some(0.20), false, None),
            meter("7d", "Weekly limit", Some(0.30), false, None),
            meter("monthly", "Monthly limit", Some(0.70), false, None),
        ];
        assert!(UsageIndicator::make(&calm_monthly, None, 1000).is_dual());

        let warn_monthly = [
            meter("5h", "5-hour limit", Some(0.20), false, None),
            meter("7d", "Weekly limit", Some(0.30), false, None),
            meter("monthly", "Monthly limit", Some(0.85), false, None),
        ];
        let ind = UsageIndicator::make(&warn_monthly, None, 1000);
        assert!(!ind.is_dual());
        assert_eq!(ind.label_text(), "85%");
        assert_eq!(ind.accessibility_value(), "Monthly 85%");
    }

    #[test]
    fn single_window_and_context_fallbacks() {
        let only_weekly = [meter(
            "week",
            "Weekly \u{b7} all models",
            Some(0.45),
            false,
            None,
        )];
        let ind = UsageIndicator::make(&only_weekly, Some(0.2), 1000);
        assert!(!ind.is_dual());
        assert!(ind.inner_ring().is_none());
        assert_eq!(ind.label_text(), "45%");

        let ind = UsageIndicator::make(&[], Some(0.42), 1000);
        assert_eq!(ind.mode, IndicatorMode::Context(0.42));
        assert_eq!(ind.label_text(), "42%");
        assert_eq!(ind.accessibility_value(), "42% full");
        assert_eq!(ind.tooltip(Some(0.42)), "Context 42% full");

        let empty = UsageIndicator::make(&[], None, 1000);
        assert!(!empty.has_value());
        assert_eq!(empty.label_text(), "Usage");
    }

    #[test]
    fn expired_nonnumeric_meter_never_fabricates_zero_ring() {
        let expired_text_only = [meter("note", "Weekly quota", None, true, Some(500))];
        let ind = UsageIndicator::make(&expired_text_only, Some(0.33), 1000);
        assert_eq!(ind.mode, IndicatorMode::Context(0.33));
        assert_eq!(ind.label_text(), "33%");

        let none = UsageIndicator::make(&expired_text_only, None, 1000);
        assert_eq!(none.mode, IndicatorMode::None);
        assert!(!none.has_value());

        let expired_numeric = [meter("5h", "5-hour limit", Some(0.99), true, Some(500))];
        let ind = UsageIndicator::make(&expired_numeric, Some(0.33), 1000);
        assert_eq!(ind.primary_fraction(), Some(0.0));
        assert_eq!(ind.primary_tone(), Tone::Calm);

        let active_reached = [meter("note", "Weekly quota", None, true, Some(5000))];
        let ind = UsageIndicator::make(&active_reached, None, 1000);
        assert_eq!(ind.primary_fraction(), Some(1.0));
        assert_eq!(ind.primary_tone(), Tone::Out);
    }

    #[test]
    fn next_reset_ignores_past_and_nonnumeric_unreached_meters() {
        let meters = [
            meter("past", "5-hour", Some(0.5), false, Some(900)),
            meter("text", "Note", None, false, Some(1100)),
            meter("future-a", "Weekly", Some(0.4), false, Some(5000)),
            meter("future-b", "5-hour", None, true, Some(2500)),
        ];
        assert_eq!(UsageIndicator::next_reset_ms(&meters, 1000), Some(2500));
        assert_eq!(UsageIndicator::next_reset_ms(&meters, 5000), None);
    }

    #[test]
    fn nan_fractions_clamp_to_zero() {
        let meters = [meter("5h", "5-hour", Some(f32::NAN), false, None)];
        let ind = UsageIndicator::make(&meters, Some(f32::NAN), 0);
        assert_eq!(ind.primary_fraction(), Some(0.0));
        assert_eq!(ind.primary_tone(), Tone::Calm);
    }

    #[test]
    fn percent_formatting_matches_header_rules() {
        assert_eq!(percent(0.0), "0%");
        assert_eq!(percent(0.004), "<1%");
        assert_eq!(percent(0.42), "42%");
        assert_eq!(percent(0.994), "99%");
        assert_eq!(percent(0.999), "99%");
        assert_eq!(percent(1.0), "100%");
        assert_eq!(percent(1e30), "999%");
    }
}
