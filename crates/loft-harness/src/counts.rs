// New for Aere Agents.
//! Token counts as agents report them. Some count cached input inside the
//! input, others beside it, and one counts thinking beside the answer. Which
//! it is follows from the total; where the counts don't add up in a known way,
//! nothing is worked out from them. No count is ever made up.

use loft_protocol::{ModelTokens, Tokens, Usage};
use serde_json::Value;

/// More than any chat has: a number like that is no count.
pub const MOST: u64 = 1_000_000_000_000_000;
const MAX_MODELS: usize = 8;
/// So many are looked at to find the most used.
const MAX_ROWS: usize = 64;
const MAX_NAME: usize = 60;
/// More dollars than anybody spends in a chat.
const MOST_DOLLARS: f64 = 1e9;

/// One set of counts. A part that isn't reported is `None`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Counts {
    pub total: u64,
    pub input: Option<u64>,
    pub output: Option<u64>,
    pub thinking: Option<u64>,
    pub cache_read: Option<u64>,
    pub cache_write: Option<u64>,
}

/// How an agent's counts add up to its total.
#[derive(Clone, Copy, PartialEq)]
enum Shape {
    /// The input has the cached tokens in it, the output the thinking (ACP,
    /// Codex).
    CacheInInput,
    /// The cached tokens are beside the input (Claude Code, Antigravity).
    CacheBeside,
    /// The thinking is beside the output too (OpenCode).
    ThinkingBeside,
}

fn count(value: &Value, key: &str) -> Option<u64> {
    value.get(key)?.as_u64().filter(|n| *n < MOST)
}

/// A price in dollars.
pub fn dollars(value: Option<&Value>) -> Option<f64> {
    let amount = value?.as_f64()?;
    (0.0..=MOST_DOLLARS).contains(&amount).then_some(amount)
}

/// What both have, added up; what only one has.
fn plus(a: Option<u64>, b: Option<u64>) -> Option<u64> {
    match (a, b) {
        (Some(a), Some(b)) => Some(a.saturating_add(b)),
        (a, b) => a.or(b),
    }
}

impl Counts {
    /// ACP's `Usage`.
    pub fn acp(usage: &Value) -> Option<Self> {
        let n = |key| count(usage, key);
        Some(Self {
            total: n("totalTokens")?,
            input: n("inputTokens"),
            output: n("outputTokens"),
            thinking: n("thoughtTokens"),
            cache_read: n("cachedReadTokens"),
            cache_write: n("cachedWriteTokens"),
        })
    }

    /// Codex's `TokenUsageBreakdown`.
    pub fn codex(usage: &Value) -> Option<Self> {
        let n = |key| count(usage, key);
        Some(Self {
            total: n("totalTokens")?,
            input: n("inputTokens"),
            output: n("outputTokens"),
            thinking: n("reasoningOutputTokens"),
            cache_read: n("cachedInputTokens"),
            cache_write: n("cacheWriteInputTokens"),
        })
    }

    /// The `usage` of a result of Claude Code's.
    pub fn claude(usage: &Value) -> Option<Self> {
        let details = usage.get("output_tokens_details");
        let thinking = details.and_then(|d| count(d, "thinking_tokens"));
        Self::beside_the_cache([
            count(usage, "input_tokens"),
            count(usage, "output_tokens"),
            thinking,
            count(usage, "cache_read_input_tokens"),
            count(usage, "cache_creation_input_tokens"),
        ])
    }

    /// One model's row in what Claude Code says by model. Without its
    /// thinking, which leaves out turns that ran on an older version.
    pub fn claude_model(usage: &Value) -> Option<Self> {
        Self::beside_the_cache([
            count(usage, "inputTokens"),
            count(usage, "outputTokens"),
            None,
            count(usage, "cacheReadInputTokens"),
            count(usage, "cacheCreationInputTokens"),
        ])
    }

    /// Anthropic's counts come without a total: it is all of them.
    fn beside_the_cache(parts: [Option<u64>; 5]) -> Option<Self> {
        let [input, output, thinking, cache_read, cache_write] = parts;
        let all = [input, output, cache_read, cache_write];
        Some(Self {
            total: all.into_iter().reduce(plus)??,
            input,
            output,
            thinking,
            cache_read,
            cache_write,
        })
    }

    pub fn add(&mut self, more: &Self) {
        self.total = self.total.saturating_add(more.total);
        self.input = plus(self.input, more.input);
        self.output = plus(self.output, more.output);
        self.thinking = plus(self.thinking, more.thinking);
        self.cache_read = plus(self.cache_read, more.cache_read);
        self.cache_write = plus(self.cache_write, more.cache_write);
    }

    /// What a running count gained since it was `earlier`. `None`: nothing, or
    /// it went back, so it isn't the same count any more.
    pub fn since(&self, earlier: &Self) -> Option<Self> {
        let gained = |now: Option<u64>, was: Option<u64>| match now {
            Some(now) => now.checked_sub(was.unwrap_or(0)).map(Some),
            None => Some(None),
        };
        Some(Self {
            total: self.total.checked_sub(earlier.total).filter(|n| *n > 0)?,
            input: gained(self.input, earlier.input)?,
            output: gained(self.output, earlier.output)?,
            thinking: gained(self.thinking, earlier.thinking)?,
            cache_read: gained(self.cache_read, earlier.cache_read)?,
            cache_write: gained(self.cache_write, earlier.cache_write)?,
        })
    }

    fn cache(&self) -> u64 {
        plus(self.cache_read, self.cache_write).unwrap_or(0)
    }

    fn shape(&self) -> Option<Shape> {
        let own = self.input?.checked_add(self.output?)?;
        let with_cache = own.checked_add(self.cache())?;
        let with_all = with_cache.checked_add(self.thinking.unwrap_or(0))?;
        match self.total {
            total if total == own => Some(Shape::CacheInInput),
            total if total == with_cache => Some(Shape::CacheBeside),
            total if total == with_all => Some(Shape::ThinkingBeside),
            _ => None,
        }
    }

    /// As they are shown, with the `models` they went to: each token in one
    /// part. `None`: there were none.
    pub fn tokens(&self, mut models: Vec<ModelTokens>) -> Option<Tokens> {
        if self.total == 0 {
            return None;
        }
        models.retain(|m| m.total > 0 && !m.name.is_empty());
        models.sort_by(|a, b| b.total.cmp(&a.total).then_with(|| a.name.cmp(&b.name)));
        models.truncate(MAX_MODELS);
        let shape = self.shape();
        let cache = self.cache();
        let thinking = self.thinking.filter(|n| *n > 0);
        let new_input = self.input.filter(|_| shape.is_some());
        let is_inside = matches!(shape, Some(Shape::CacheInInput | Shape::CacheBeside));
        let answer = self.output.map(|output| match thinking {
            Some(thinking) if is_inside => output.saturating_sub(thinking),
            _ => output,
        });
        Some(Tokens {
            total: self.total,
            cache_read: self.cache_read,
            cache_write: self.cache_write,
            new_input: new_input.map(|input| match shape {
                Some(Shape::CacheInInput) => input.saturating_sub(cache),
                _ => input,
            }),
            input: self.input.filter(|_| shape.is_none()),
            answer,
            thinking,
            models,
        })
    }

    /// A turn's usage, with no cost or time.
    pub fn usage(&self, models: Vec<ModelTokens>) -> Usage {
        let reply = self.tokens(models);
        let shown = reply.clone().unwrap_or_default();
        Usage {
            input_tokens: shown.new_input.or(shown.input).unwrap_or(0),
            // The thinking is output too, wherever the agent counts it.
            output_tokens: match self.shape() {
                Some(Shape::ThinkingBeside) => plus(self.output, self.thinking).unwrap_or(0),
                _ => self.output.unwrap_or(0),
            },
            cache_read_tokens: self.cache_read.unwrap_or(0),
            cache_write_tokens: self.cache_write.unwrap_or(0),
            reply,
            ..Usage::default()
        }
    }
}

/// What went to one model, by the name the agent has for it.
pub fn model(name: &str, total: u64) -> ModelTokens {
    ModelTokens {
        name: crate::modes::line(name, MAX_NAME),
        total,
    }
}

/// `more` added to the rows of the same models in `all`.
pub fn add_models(all: &mut Vec<ModelTokens>, more: Vec<ModelTokens>) {
    for model in more {
        let same = all.iter_mut().find(|m| m.name == model.name);
        if let Some(same) = same {
            same.total = same.total.saturating_add(model.total);
        } else if all.len() < MAX_ROWS {
            all.push(model);
        }
    }
}

/// ACP's counts by model, `[{ "model": …, "usage": {…} }]`.
pub fn acp_models(rows: &Value) -> Vec<ModelTokens> {
    let rows = rows.as_array().into_iter().flatten().take(MAX_ROWS);
    let models = rows.filter_map(|row| {
        let counts = Counts::acp(row.get("usage")?)?;
        Some(model(row.get("model")?.as_str()?, counts.total))
    });
    models.collect()
}

/// Counts by model as Claude Code has them, `{"<model>": {…}}`: all of them
/// together, and each model's.
pub fn claude_models(by_model: &Value) -> Option<(Counts, Vec<ModelTokens>)> {
    let mut all: Option<Counts> = None;
    let mut models = Vec::new();
    for (name, usage) in by_model.as_object()?.iter().take(MAX_ROWS) {
        let Some(counts) = Counts::claude_model(usage) else {
            continue;
        };
        models.push(model(name, counts.total));
        match &mut all {
            Some(all) => all.add(&counts),
            None => all = Some(counts),
        }
    }
    Some((all?, models))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn parts(tokens: &Tokens) -> [Option<u64>; 6] {
        [
            tokens.cache_read,
            tokens.cache_write,
            tokens.new_input,
            tokens.input,
            tokens.answer,
            tokens.thinking,
        ]
    }

    /// Each token is in one part, however the agent counts.
    #[test]
    fn counts_are_told_apart_by_how_they_add_up() {
        let acp = |total: u64, input: u64, output: u64, thinking: u64, read: u64, write: u64| {
            let usage = json!({ "totalTokens": total, "inputTokens": input, "outputTokens": output,
                "thoughtTokens": thinking, "cachedReadTokens": read, "cachedWriteTokens": write });
            Counts::acp(&usage).unwrap()
        };
        let some = |parts: [u64; 6]| parts.map(|n| (n < u64::MAX).then_some(n));
        const NO: u64 = u64::MAX;
        for (counts, shown, output) in [
            // The cache in the input, thinking in the output.
            (acp(120, 100, 20, 5, 60, 10), [60, 10, 30, NO, 15, 5], 20),
            // The cache beside the input.
            (acp(130, 40, 20, 5, 60, 10), [60, 10, 40, NO, 15, 5], 20),
            // The thinking beside the output too.
            (acp(135, 40, 20, 5, 60, 10), [60, 10, 40, NO, 20, 5], 25),
            // It adds up in no way that is known: as the agent names them.
            (acp(500, 40, 20, 5, 60, 10), [60, 10, NO, 40, 20, 5], 20),
        ] {
            let usage = counts.usage(vec![]);
            let reply = usage.reply.unwrap();
            assert_eq!(reply.total, counts.total);
            assert_eq!(parts(&reply), some(shown), "{counts:?}");
            assert_eq!(usage.output_tokens, output, "{counts:?}");
        }
    }

    #[test]
    fn what_is_not_reported_is_left_out() {
        assert_eq!(Counts::acp(&json!({})), None);
        // Whether the cache is in the input isn't known without a total.
        let parts_only = json!({ "inputTokens": 40, "outputTokens": 20, "cachedReadTokens": 60 });
        assert_eq!(Counts::acp(&parts_only), None);
        assert_eq!(Counts::codex(&json!({ "inputTokens": 5 })), None);
        assert_eq!(Counts::claude(&json!({ "speed": "standard" })), None);
        assert_eq!(claude_models(&json!({})), None);
        // Not a count.
        for total in [json!(-1), json!("7"), json!(1.5), json!(1e18), json!(true)] {
            assert_eq!(Counts::codex(&json!({ "totalTokens": total })), None);
        }
        let total = Counts::acp(&json!({ "totalTokens": 7 })).unwrap();
        let tokens = total.tokens(vec![]).unwrap();
        assert_eq!((tokens.total, parts(&tokens)), (7, [None; 6]));
        // Nothing used is nothing to show.
        let zeros = json!({ "input_tokens": 0, "output_tokens": 0 });
        assert_eq!(Counts::claude(&zeros).unwrap().tokens(vec![]), None);
    }

    #[test]
    fn a_running_count_says_what_it_gained() {
        let at = |total, input, output| Counts {
            total,
            input: Some(input),
            output: Some(output),
            ..Counts::default()
        };
        assert_eq!(at(30, 20, 10).since(&at(12, 10, 2)), Some(at(18, 10, 8)));
        assert_eq!(at(30, 20, 10).since(&at(30, 20, 10)), None, "nothing");
        // One part went back: another count.
        assert_eq!(at(30, 5, 25).since(&at(12, 10, 2)), None);
        assert_eq!(at(3, 2, 1).since(&at(12, 10, 2)), None);
    }

    #[test]
    fn the_models_are_named_the_most_used_first() {
        let row = |n: u64| json!({ "inputTokens": n, "outputTokens": 1 });
        let mut by_model = json!({ "small": row(1), "large\u{202e}\u{200b}[1m]": row(9),
            "none": {}, "\u{200b}": row(3) });
        let (all, models) = claude_models(&by_model).unwrap();
        assert_eq!(all.total, 16);
        let tokens = all.tokens(models).unwrap();
        assert_eq!(tokens.models, [model("large[1m]", 10), model("small", 2)]);
        // An agent could name any number of them.
        for n in 0..50 {
            by_model["m".repeat(n + 100)] = row(5);
        }
        let (all, models) = claude_models(&by_model).unwrap();
        let tokens = all.tokens(models).unwrap();
        assert_eq!(tokens.models.len(), MAX_MODELS);
        assert!(tokens.models.iter().all(|m| m.name.len() <= MAX_NAME));
    }

    /// Whatever a broken or hostile agent says: no overflow, no endless work.
    #[test]
    fn huge_counts_and_long_lists_stay_within_bounds() {
        let big = json!({ "inputTokens": MOST - 1, "outputTokens": MOST - 1,
            "cacheReadInputTokens": MOST - 1, "cacheCreationInputTokens": MOST - 1 });
        let rows = (0..100_000).map(|n| (n.to_string(), big.clone()));
        let (mut all, models) = claude_models(&Value::Object(rows.collect())).unwrap();
        assert_eq!(models.len(), MAX_ROWS);
        for _ in 0..70 {
            all.add(&all.clone());
        }
        assert_eq!(all.usage(models).reply.unwrap().total, u64::MAX);

        let row = |n: usize| json!({ "model": n.to_string(), "usage": { "totalTokens": 1 } });
        let mut some = acp_models(&(0..1_000).map(row).collect());
        assert_eq!(some.len(), MAX_ROWS);
        let more = (900..2_000).map(|n| model(&n.to_string(), 1)).collect();
        add_models(&mut some, more);
        add_models(&mut some, vec![model("0", 2)]);
        assert_eq!((some.len(), some[0].total), (MAX_ROWS, 3));
    }

    #[test]
    fn only_a_price_somebody_could_pay_is_one() {
        assert_eq!(dollars(Some(&json!(0.25))), Some(0.25));
        assert_eq!(dollars(Some(&json!(0))), Some(0.0));
        for no in [json!(-5), json!(1e300), json!("7"), json!(null)] {
            assert_eq!(dollars(Some(&no)), None, "{no}");
        }
        assert_eq!(dollars(None), None);
    }
}
