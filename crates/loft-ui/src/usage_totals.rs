// Changed for Aere Agents: new here.
//! PR 44 cumulative token totals (`UsageReport`'s `token_totals`) for the `All agents` display.

use serde_json::Value;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct ModelTotal {
    pub agent: String,
    pub model: String,
    pub total: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Cumulative {
    pub total: u64,
    pub input: u64,
    pub output: u64,
    pub cache_read: u64,
    pub cache_write: u64,
    pub thought: Option<u64>,
    pub unreported_turns: u32,
    pub models: Vec<ModelTotal>,
}

impl Cumulative {
    /// Reads `token_totals.all` from the daemon's `UsageReport`.
    pub(crate) fn parse(report: &Value) -> Option<Self> {
        let all = report.get("token_totals")?.get("all")?;
        if !all.is_object() {
            return None;
        }
        let n = |key: &str| all.get(key).and_then(Value::as_u64).unwrap_or(0);
        let models = all
            .get("byModel")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .take(32)
            .filter_map(|row| {
                let agent = row.get("agent")?.as_str()?.to_owned();
                let model = row.get("model")?.as_str()?.to_owned();
                let total = row.get("total")?.as_u64().unwrap_or(0);
                (!agent.is_empty() && !model.is_empty()).then_some(ModelTotal {
                    agent,
                    model,
                    total,
                })
            })
            .collect();
        Some(Self {
            total: n("total"),
            input: n("input"),
            output: n("output"),
            cache_read: n("cacheRead"),
            cache_write: n("cacheWrite"),
            thought: all.get("thought").and_then(Value::as_u64),
            unreported_turns: all
                .get("unreportedTurns")
                .and_then(Value::as_u64)
                .unwrap_or(0)
                .min(u64::from(u32::MAX)) as u32,
            models,
        })
    }

    /// One plain line of cumulative totals, for the `All agents` card.
    pub(crate) fn summary_line(&self) -> String {
        let count = crate::usage_card::count;
        let mut parts = vec![format!("{} tokens", count(self.total))];
        if self.cache_read > 0 {
            parts.push(format!("{} cached", count(self.cache_read)));
        }
        if self.input > 0 {
            parts.push(format!("{} input", count(self.input)));
        }
        if self.output > 0 {
            parts.push(format!("{} output", count(self.output)));
        }
        if let Some(thought) = self.thought.filter(|value| *value > 0) {
            parts.push(format!("{} thinking", count(thought)));
        }
        parts.join(" \u{b7} ")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn cumulative_usage_reads_all_agents_totals_and_formats_short() {
        let report = json!({
            "token_totals": {
                "all": {
                    "total": 1_234_000,
                    "input": 40_000,
                    "output": 60_000,
                    "cacheRead": 900_000,
                    "cacheWrite": 20_000,
                    "thought": 5_000,
                    "unreportedTurns": 2,
                    "byModel": [
                        {"agent": "claude", "model": "opus-5", "total": 1_000_000},
                        {"agent": "codex", "model": "gpt-5", "total": 234_000}
                    ]
                },
                "projects": [],
                "threads": []
            }
        });
        let totals = Cumulative::parse(&report).unwrap();
        assert_eq!(totals.total, 1_234_000);
        assert_eq!(totals.cache_read, 900_000);
        assert_eq!(totals.unreported_turns, 2);
        assert_eq!(totals.models.len(), 2);
        assert_eq!(totals.models[1].agent, "codex");
        assert_eq!(
            totals.summary_line(),
            "1.23M tokens \u{b7} 900k cached \u{b7} 40k input \u{b7} 60k output \u{b7} 5k thinking"
        );
        assert!(Cumulative::parse(&json!({})).is_none());
        assert!(Cumulative::parse(&json!({"token_totals": {"all": {}}})).is_some());
    }
}
