//! How much of its plan an agent has left, from the agent's own report, and which agent has the most.
//!
//! Every agent that says so has a shape of its own: Claude Code's `get_usage`, Codex's `account/rateLimits/read`, Antigravity's
//! `/usage` and what OpenCode's own service says of its Go plan ([`opencode`]). [`read`] makes one list of them. An agent that says nothing has no limits here, which means "not known" and never "plenty".
//!
//! There is no clock and no zone in here: both are handed in. A report is text from another program, so what doesn't look like a limit is
//! left out, and there is a bound on how many are kept.

mod antigravity;
pub mod opencode;

pub use antigravity::{
    from_text as antigravity_from_text, quota_reached as antigravity_quota_reached,
};

use serde_json::Value;
use std::time::Duration;

/// From here on (percent used) an agent is nearly out.
pub const LOW: f64 = 95.0;

const MAX_LIMITS: usize = 64;
const MAX_NAME: usize = 200;

/// One limit of a plan: a 5-hour window, a week, a week of one model.
#[derive(Debug, Clone, PartialEq)]
pub struct Limit {
    /// Percent used, 0 to 100.
    pub used: f64,
    pub resets_at_ms: Option<i64>,
    /// The models it counts for, as the agent names them. Empty: all.
    models: Vec<String>,
    /// It counts only for models of this provider, the first part of their names.
    provider: Option<&'static str>,
}

impl Limit {
    pub fn left(&self) -> f64 {
        100.0 - self.used
    }

    pub fn is_low(&self) -> bool {
        self.used >= LOW
    }
}

/// The limits in an agent's report. Empty: it doesn't say.
pub fn read(report: &Value) -> Vec<Limit> {
    let mut out = Vec::new();
    claude(report, &mut out);
    codex(report, &mut out);
    antigravity::read(report, &mut out);
    opencode::read(report, &mut out);
    out
}

fn percent(value: Option<&Value>) -> Option<f64> {
    let n = value?.as_f64()?;
    n.is_finite().then(|| n.clamp(0.0, 100.0))
}

fn time(value: Option<&Value>) -> Option<i64> {
    let at = chrono::DateTime::parse_from_rfc3339(value?.as_str()?).ok()?;
    Some(at.timestamp_millis())
}

/// A model's name in words that can be compared: `claude-opus-5-5` and
/// "Claude Opus 5.5" are both " claude opus 5 5 ".
fn words(name: &str) -> String {
    let mut out = String::from(" ");
    for c in name.chars().take(MAX_NAME) {
        if c.is_alphanumeric() {
            out.extend(c.to_lowercase());
        } else if !out.ends_with(' ') {
            out.push(' ');
        }
    }
    if !out.ends_with(' ') {
        out.push(' ');
    }
    out
}

/// `rate_limits.limits[]` of `get_usage`. A week of one model has its name in
/// `scope`.
fn claude(report: &Value, out: &mut Vec<Limit>) {
    let limits = report.pointer("/rate_limits/limits");
    let limits = limits.and_then(Value::as_array).into_iter().flatten();
    for limit in limits.take(MAX_LIMITS) {
        let Some(used) = percent(limit.get("percent")) else {
            continue;
        };
        let model = limit.pointer("/scope/model/display_name");
        out.push(Limit {
            used,
            resets_at_ms: time(limit.get("resets_at")),
            models: model
                .and_then(Value::as_str)
                .map(words)
                .into_iter()
                .collect(),
            provider: None,
        });
    }
}

/// The two windows of `account/rateLimits/read`, each with its reset in
/// seconds since 1970.
fn codex(report: &Value, out: &mut Vec<Limit>) {
    let Some(limits) = report.pointer("/rateLimits/rateLimits") else {
        return;
    };
    for window in ["primary", "secondary"]
        .iter()
        .filter_map(|w| limits.get(*w))
    {
        let Some(used) = percent(window.get("usedPercent")) else {
            continue;
        };
        let resets = window.get("resetsAt").and_then(Value::as_i64);
        out.push(Limit {
            used,
            resets_at_ms: resets.filter(|s| *s > 0).map(|s| s.saturating_mul(1000)),
            models: Vec::new(),
            provider: None,
        });
    }
}

/// The limit that ends `model`'s work first: the fullest of those that count
/// for it at `now_ms`. One that has reset since the report is empty again.
///
/// A limit for some models counts if the model is one of them, and of two
/// that name it only the closer one ("Gemini 4 Argon", not "Gemini").
/// Without a model, or if the report doesn't name it anywhere, every limit
/// counts that isn't known to be for another model. One for a provider's
/// models counts only for those.
pub fn fullest(limits: &[Limit], model: Option<&str>, now_ms: i64) -> Option<Limit> {
    let is_its = |limit: &Limit| {
        let is_of = |provider| model.is_some_and(|model| opencode::is_of(model, provider));
        limit.provider.is_none_or(is_of)
    };
    let limits: Vec<&Limit> = limits.iter().filter(|limit| is_its(limit)).collect();
    let model = model.map(words);
    // How closely each limit names the model; 0: not at all.
    let close = |limit: &Limit| -> usize {
        let model = model.as_deref().unwrap_or_default();
        let named = limit
            .models
            .iter()
            .filter(|m| m.len() > 2 && model.contains(m.as_str()));
        named.map(String::len).max().unwrap_or(0)
    };
    let closest = limits.iter().map(|limit| close(limit)).max().unwrap_or(0);
    let for_all = limits.iter().any(|l| l.models.is_empty());
    let counts = |limit: &Limit| {
        limit.models.is_empty()
            || model.is_none()
            || if closest > 0 {
                close(limit) == closest
            } else {
                !for_all
            }
    };
    let now = |limit: &Limit| {
        let mut limit = limit.clone();
        if limit.resets_at_ms.is_some_and(|at| at <= now_ms) {
            limit.used = 0.0;
            limit.resets_at_ms = None;
        }
        limit
    };
    // Of two that are as full, the one that lasts longer.
    let order = |a: &Limit, b: &Limit| {
        a.used
            .total_cmp(&b.used)
            .then(a.resets_at_ms.cmp(&b.resets_at_ms))
    };
    let counting = limits.into_iter().filter(|limit| counts(limit));
    counting.map(now).max_by(order)
}

/// An agent that could go on with a chat.
#[derive(Debug, Clone, PartialEq)]
pub struct Agent {
    pub id: String,
    /// Percent left; `None`: it doesn't say.
    pub left: Option<f64>,
}

/// Those with something left, the one with the most first. Those that don't
/// say come last: nobody knows what they have.
pub fn by_most_left(agents: Vec<Agent>) -> Vec<Agent> {
    let mut out: Vec<Agent> = agents
        .into_iter()
        .filter(|a| a.left.is_none_or(|left| 100.0 - left < LOW))
        .collect();
    let left = |a: &Agent| a.left.unwrap_or(-1.0);
    out.sort_by(|a, b| left(b).total_cmp(&left(a)).then_with(|| a.id.cmp(&b.id)));
    out
}

/// How long an agent's report stays good when it had `used` percent used:
/// asking costs a little, and an agent with plenty left isn't out a minute
/// later.
pub fn good_for(used: Option<f64>) -> Duration {
    let minutes = match used {
        Some(used) if used >= 80.0 => 1,
        Some(used) if used >= 50.0 => 3,
        _ => 10,
    };
    Duration::from_secs(minutes * 60)
}

#[cfg(test)]
mod tests;
