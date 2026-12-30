//! Antigravity's `/usage`: groups of models, each with its limits.

use super::{Limit, MAX_LIMITS, MAX_NAME, time, words};
use chrono::NaiveDateTime;
use serde_json::{Value, json};
use std::time::Duration;

/// The longest answer that is read.
const MAX_TEXT: usize = 64 * 1024;

/// The groups of a report: what `agy` answers as JSON, or [`from_text`].
pub(crate) fn read(report: &Value, out: &mut Vec<Limit>) {
    let groups = report.pointer("/command/data/groups");
    let groups = groups.and_then(Value::as_array).into_iter().flatten();
    for group in groups.take(MAX_LIMITS) {
        let room = MAX_LIMITS.saturating_sub(out.len());
        let text = |key: &str| group.get(key).and_then(Value::as_str).unwrap_or_default();
        let models = models(text("name"), text("description"));
        let buckets = group.get("buckets").and_then(Value::as_array);
        for bucket in buckets.into_iter().flatten().take(room) {
            let left = bucket.get("remaining_fraction").and_then(Value::as_f64);
            let Some(left) = left.filter(|l| l.is_finite()) else {
                continue;
            };
            if bucket.get("disabled").and_then(Value::as_bool) == Some(true) {
                continue;
            }
            out.push(Limit {
                used: 100.0 * (1.0 - left.clamp(0.0, 1.0)),
                resets_at_ms: time(bucket.get("reset_time")),
                models: models.clone(),
                provider: None,
            });
        }
    }
}

/// The models a group counts for: those its description lists, and the
/// families in its name ("Claude and GPT models").
fn models(name: &str, description: &str) -> Vec<String> {
    let name = name.trim();
    let families = match name.len().checked_sub(" models".len()) {
        Some(at) if name.is_char_boundary(at) && name[at..].eq_ignore_ascii_case(" models") => {
            &name[..at]
        }
        _ => name,
    };
    let listed = description
        .split_once("Models within this group:")
        .map_or("", |(_, list)| list);
    let families = families.split(" and ").flat_map(|f| f.split([',', '&']));
    let all = families.chain(listed.split(','));
    all.map(words)
        .filter(|m| !m.trim().is_empty())
        .take(MAX_LIMITS)
        .collect()
}

/// What `/usage` answers in a conversation (`agy` 1.5.31 and later), as the
/// JSON it prints elsewhere. `None` if there is no quota in a form known
/// here, so a changed answer shows nothing rather than something wrong.
///
/// ```text
/// ### Quota
/// - **Gemini Models**
///   - Weekly Limit Remaining: 74% (resets 2026-12-21 13:01 PST)
/// ```
///
/// The time is in the computer's own zone; `to_ms` knows it.
pub fn from_text(text: &str, to_ms: impl Fn(NaiveDateTime) -> Option<i64>) -> Option<Value> {
    if text.len() > MAX_TEXT {
        return None;
    }
    let mut groups: Vec<(String, Vec<Value>)> = Vec::new();
    let mut in_quota = false;
    for line in text.lines() {
        if let Some(heading) = line.trim_start().strip_prefix('#') {
            in_quota = heading
                .trim_matches(['#', ' '])
                .eq_ignore_ascii_case("quota");
        } else if !in_quota {
        } else if let Some(name) = group(line) {
            if groups.len() == MAX_LIMITS {
                break;
            }
            groups.push((name, Vec::new()));
        } else if let (Some(bucket), Some((_, buckets))) = (bucket(line, &to_ms), groups.last_mut())
            && buckets.len() < MAX_LIMITS
        {
            buckets.push(bucket);
        }
    }
    let groups: Vec<Value> = groups
        .into_iter()
        .filter(|(_, buckets)| !buckets.is_empty())
        .map(|(name, buckets)| json!({"name": name, "buckets": buckets}))
        .collect();
    (!groups.is_empty()).then(|| json!({"command": {"name": "usage", "data": {"groups": groups}}}))
}

/// `- **Gemini Models**`, at the start of a line.
fn group(line: &str) -> Option<String> {
    let name = line.strip_prefix("- **")?.trim_end().strip_suffix("**")?;
    let name: String = name.trim().chars().take(MAX_NAME).collect();
    (!name.is_empty()).then_some(name)
}

/// `  - Weekly Limit Remaining: 74% (resets 2026-12-21 13:01 PST)`.
fn bucket(line: &str, to_ms: impl Fn(NaiveDateTime) -> Option<i64>) -> Option<Value> {
    if !line.starts_with([' ', '\t']) {
        return None;
    }
    let (name, value) = line.trim().strip_prefix("- ")?.split_once(':')?;
    let (left, resets) = match value.split_once("(resets ") {
        Some((left, resets)) => (left, resets.trim_end().strip_suffix(')')),
        None => (value, None),
    };
    let left: f64 = left.trim().strip_suffix('%')?.trim().parse().ok()?;
    if !left.is_finite() {
        return None;
    }
    let name: String = name.trim().chars().take(MAX_NAME).collect();
    let window = match words(&name).trim() {
        n if n.starts_with("five hour") || n.starts_with("5 hour") => "5h",
        n if n.starts_with("weekly") => "weekly",
        _ => "",
    };
    let mut out = json!({"name": name, "remaining_fraction": left.clamp(0.0, 100.0) / 100.0});
    if !window.is_empty() {
        out["window"] = window.into();
    }
    let at = resets
        .and_then(local_time)
        .and_then(to_ms)
        .and_then(chrono::DateTime::from_timestamp_millis);
    if let Some(at) = at {
        out["reset_time"] = at.to_rfc3339().into();
    }
    Some(out)
}

/// `2026-12-21 13:01 PST`, without its zone.
fn local_time(text: &str) -> Option<NaiveDateTime> {
    let mut parts = text.split_whitespace();
    let (day, time) = (parts.next()?, parts.next()?);
    let text = format!("{day} {time}");
    ["%Y-%m-%d %H:%M", "%Y-%m-%d %H:%M:%S"]
        .iter()
        .find_map(|format| NaiveDateTime::parse_from_str(&text, format).ok())
}

/// Whether an error of `agy`'s says that the plan is used up, and in how long
/// it said it can go on: "Individual quota reached. Please upgrade your
/// subscription to increase your limits. Resets in 1h56m59s."
pub fn quota_reached(error: &str) -> Option<Option<Duration>> {
    let error: String = error.chars().take(1000).collect::<String>().to_lowercase();
    if !error.contains("quota reached") {
        return None;
    }
    let after = error.split_once("resets in ").map(|(_, after)| after);
    Some(after.and_then(duration))
}

/// `1h56m59s`, also with days and with parts left out.
fn duration(text: &str) -> Option<Duration> {
    let mut seconds = 0u64;
    let mut number = String::new();
    let mut any = false;
    for c in text.chars() {
        let unit = match c {
            '0'..='9' if number.len() < 6 => {
                number.push(c);
                continue;
            }
            'd' => 86_400,
            'h' => 3_600,
            'm' => 60,
            's' => 1,
            _ => break,
        };
        let Ok(n) = std::mem::take(&mut number).parse::<u64>() else {
            break;
        };
        seconds += n * unit;
        any = true;
    }
    any.then(|| Duration::from_secs(seconds))
}
