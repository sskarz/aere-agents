//! OpenCode's Go plan. Its own service says how much of it is used, of the account it is signed in to, and it counts only for the
//! models that come from it.

use crate::Limit;
use serde_json::{Value, json};

/// The provider of the plan's models: `opencode-go/glm-5.3`.
pub const GO: &str = "opencode-go";
/// Where [`report`] puts it.
const KEY: &str = "openCodeGo";
/// As the service calls its windows, and as people do.
const WINDOWS: [(&str, &str); 3] = [
    ("rolling", "5-hour"),
    ("weekly", "Weekly"),
    ("monthly", "Monthly"),
];
/// No time of day is later, in milliseconds since 1970.
const LATEST: i64 = 100_000_000_000_000;

/// Whether the Go plan pays for `model`.
pub fn is_on_go(model: &str) -> bool {
    is_of(model, GO)
}

pub(crate) fn is_of(model: &str, provider: &str) -> bool {
    model.split_once('/').is_some_and(|(of, _)| of == provider)
}

/// What is known of the Go plan.
#[derive(Debug, Clone, PartialEq)]
pub struct GoPlan {
    /// OpenCode says it only of the account it is signed in to.
    pub has_account: bool,
    /// It isn't signed in, and somebody may miss the limits: a key of the plan is kept, or a sign-in that ended.
    pub needs_account: bool,
    /// Empty: no Go plan.
    pub windows: Vec<GoWindow>,
}

/// One of its limits.
#[derive(Debug, Clone, PartialEq)]
pub struct GoWindow {
    pub id: &'static str,
    /// "5-hour"
    pub name: &'static str,
    /// Percent used, 0 to 100.
    pub used: f64,
    /// Nothing is left of it, whatever `used` says.
    pub is_reached: bool,
    pub resets_at_ms: Option<i64>,
}

/// The agent's report, from what `/api/experimental/usage/limits` answered as `data`, which is null without an account. Only the plan's
/// numbers are taken; whose account it is stands beside them. `keeps_sign_in`: OpenCode keeps a key of the plan or a sign-in of its own.
pub fn report(data: &Value, keeps_sign_in: bool) -> Value {
    let has_account = data.is_object();
    let mut said = json!({
        "hasAccount": has_account,
        "needsAccount": !has_account && keeps_sign_in,
    });
    for (id, _) in WINDOWS {
        let Some(window) = data.pointer(&format!("/go/{id}")) else {
            continue;
        };
        let Some(used) = crate::percent(window.get("percent")) else {
            continue;
        };
        let resets = window.get("resetsAt").and_then(Value::as_f64);
        #[allow(clippy::cast_possible_truncation)]
        let resets = resets.map(|at| at as i64).filter(is_a_time);
        let is_limited = window.get("limited").and_then(Value::as_bool) == Some(true);
        said[id] = json!({ "percent": used, "limited": is_limited, "resetsAt": resets });
    }
    json!({ KEY: said })
}

fn is_a_time(at: &i64) -> bool {
    (1..LATEST).contains(at)
}

/// What `report` says. `None`: it isn't OpenCode's.
pub fn go_plan(report: &Value) -> Option<GoPlan> {
    let said = report.get(KEY)?;
    let is = |key: &str| said.get(key).and_then(Value::as_bool) == Some(true);
    let windows = WINDOWS.into_iter().filter_map(|(id, name)| {
        let window = said.get(id)?;
        let used = crate::percent(window.get("percent"))?;
        let resets = window.get("resetsAt").and_then(Value::as_i64);
        let is_limited = window.get("limited").and_then(Value::as_bool) == Some(true);
        Some(GoWindow {
            id,
            name,
            used,
            is_reached: is_limited || used >= 100.0,
            resets_at_ms: resets.filter(is_a_time),
        })
    });
    Some(GoPlan {
        has_account: is("hasAccount"),
        needs_account: is("needsAccount"),
        windows: windows.collect(),
    })
}

/// What still holds of a `report` from before, at `now_ms`: nobody knows how much is used of a limit that began anew since. `None`:
/// nothing does.
pub fn still(mut report: Value, now_ms: i64) -> Option<Value> {
    let windows = go_plan(&report)?.windows;
    let is_over = |window: &GoWindow| window.resets_at_ms.is_some_and(|at| at <= now_ms);
    if !windows.is_empty() && windows.iter().all(is_over) {
        return None;
    }
    let said = report.get_mut(KEY)?.as_object_mut()?;
    for window in windows.iter().filter(|window| is_over(window)) {
        said.remove(window.id);
    }
    Some(report)
}

pub(crate) fn read(report: &Value, out: &mut Vec<Limit>) {
    let plan = go_plan(report).into_iter();
    out.extend(plan.flat_map(|plan| plan.windows).map(|window| Limit {
        used: if window.is_reached {
            100.0
        } else {
            window.used
        },
        resets_at_ms: window.resets_at_ms,
        models: Vec::new(),
        provider: Some(GO),
    }));
}
