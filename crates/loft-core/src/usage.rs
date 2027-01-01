// Changed for Aere Agents.
//! What the agents have used, from every thread's turns: tokens and cost
//! in total, per day, per agent, model, project and thread (the Usage page).

use crate::{Core, CoreResult};
use loft_protocol::{ChatCount, Response, ThreadId, Turn, Usage};
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap};

const DAY_MS: i64 = 86_400_000;
/// Longer ranges are charted by the week.
const DAILY_UP_TO: i64 = 120;

/// Tokens, cost and turns, added up: only what the agents said themselves.
#[derive(Default, Clone)]
struct Sum {
    /// As each agent counted them; the parts below needn't be all of it.
    tokens: u64,
    input: u64,
    output: u64,
    cache_read: u64,
    cache_write: u64,
    /// `None`: no agent said what its turns cost.
    cost: Option<f64>,
    /// Some of the cost is what it would be at API rates (`Usage::at_rates`).
    at_rates: bool,
    turns: u32,
    duration_ms: u64,
}

impl Sum {
    fn add(&mut self, u: &Usage) {
        let parts = [
            u.input_tokens,
            u.output_tokens,
            u.cache_read_tokens,
            u.cache_write_tokens,
        ];
        // From before the counts were the agents' own: many a cost of nothing
        // that no agent said, and none is known to have been spent.
        let is_old = !u.is_of_chat();
        // (One of a plan's is no price either.)
        let cost = u.cost_usd;
        let cost = cost.filter(|cost| *cost > 0. || !(is_old || u.at_rates));
        self.merge(&Sum {
            tokens: match &u.reply {
                Some(reply) => reply.total,
                None => parts.into_iter().fold(0, u64::saturating_add),
            },
            input: u.input_tokens,
            output: u.output_tokens,
            cache_read: u.cache_read_tokens,
            cache_write: u.cache_write_tokens,
            cost,
            at_rates: cost.is_some() && (u.at_rates || is_old),
            turns: 1,
            duration_ms: u.duration_ms.unwrap_or(0),
        });
    }

    fn merge(&mut self, o: &Sum) {
        self.tokens = self.tokens.saturating_add(o.tokens);
        self.input = self.input.saturating_add(o.input);
        self.output = self.output.saturating_add(o.output);
        self.cache_read = self.cache_read.saturating_add(o.cache_read);
        self.cache_write = self.cache_write.saturating_add(o.cache_write);
        if let Some(cost) = o.cost {
            *self.cost.get_or_insert(0.) += cost;
        }
        self.at_rates |= o.at_rates;
        self.turns += o.turns;
        self.duration_ms = self.duration_ms.saturating_add(o.duration_ms);
    }

    fn json(&self) -> Value {
        json!({
            "tokens": self.tokens,
            "input": self.input,
            "output": self.output,
            "cache_read": self.cache_read,
            "cache_write": self.cache_write,
            "cost": self.cost,
            "at_rates": self.at_rates,
            "turns": self.turns,
            "duration_ms": self.duration_ms,
        })
    }
}

/// The chat until the turn that ends now.
pub(crate) struct Before {
    /// The last thing an agent said of the whole chat.
    pub whole: Option<Box<ChatCount>>,
    /// Another agent has done a turn since, or ever if none said anything.
    pub had_another: bool,
}

/// Make sure that what `usage` says of the whole chat is that: an agent counts
/// its own conversation, and knows nothing of another one the chat had before.
/// `conversation` is the agent's id of the one it is in.
pub(crate) fn settle(usage: &mut Usage, conversation: Option<&str>, before: &Before) {
    let was = before.whole.as_ref();
    if let Some(whole) = usage.whole.as_mut() {
        whole.conversation = conversation.map(str::to_owned);
        // The account may have changed since: some of it is still at rates.
        let had_rates = was.is_some_and(|was| was.at_rates && was.cost_usd != Some(0.));
        whole.at_rates = usage.at_rates || had_rates;
    }
    // Once a count isn't the chat's it never is again: an empty one says so.
    let not_the_chat_s = Box::new(ChatCount::default());
    if before.had_another
        || was == Some(&not_the_chat_s)
        || (usage.whole.as_ref().zip(was)).is_some_and(|(now, was)| is_another(now, was))
    {
        usage.whole = Some(not_the_chat_s);
    } else if usage.reply.is_none() && usage.whole.as_ref() == was {
        // A command that took no tokens: the reply before is still the last.
        usage.whole = None;
    }
}

/// Whether `now` counts another conversation than `was`.
fn is_another(now: &ChatCount, was: &ChatCount) -> bool {
    let ids = now.conversation.as_ref().zip(was.conversation.as_ref());
    let total = |count: &ChatCount| count.tokens.as_ref().map(|t| t.total);
    let tokens = total(now).zip(total(was));
    let cost = now.cost_usd.zip(was.cost_usd);
    ids.is_some_and(|(now, was)| now != was)
        || tokens.is_some_and(|(now, was)| now < was)
        || cost.is_some_and(|(now, was)| now < was)
}

/// The model as it is named here: without a context size (`[1m]`) or a
/// provider in front (`openai/`).
fn model_name(model: &str) -> String {
    let name = model.trim().to_ascii_lowercase();
    let name = name.split('[').next().unwrap_or_default().trim();
    name.rsplit('/').next().unwrap_or_default().to_owned()
}

/// Groups by key, most tokens first, each with `extra`.
fn ranked(groups: HashMap<String, (Sum, Value)>, limit: usize) -> Vec<Value> {
    let mut rows: Vec<(String, (Sum, Value))> = groups.into_iter().collect();
    rows.sort_by(|(a_key, (a, _)), (b_key, (b, _))| {
        let by_tokens = b.tokens.cmp(&a.tokens);
        by_tokens.then_with(|| a_key.cmp(b_key))
    });
    rows.into_iter()
        .take(limit)
        .map(|(key, (sum, extra))| {
            let mut v = sum.json();
            v["key"] = json!(key);
            if let (Some(obj), Value::Object(more)) = (v.as_object_mut(), extra) {
                obj.extend(more);
            }
            v
        })
        .collect()
}

/// Cumulative normalized token totals for one chat or a project, across turns and agents.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TokenTotals {
    pub total: u64,
    pub input: u64,
    pub output: u64,
    pub cache_read: u64,
    pub cache_write: u64,
    pub thought: Option<u64>,
    pub unreported_turns: u32,
    /// (agent, model) -> totals, largest first when rendered.
    pub by_model: BTreeMap<(String, String), ModelTotal>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ModelTotal {
    pub total: u64,
    pub input: u64,
    pub output: u64,
    pub cache_read: u64,
    pub cache_write: u64,
}

impl TokenTotals {
    fn add_usage(&mut self, usage: &Usage, agent: &str, model: Option<&str>) {
        let parts = [
            usage.input_tokens,
            usage.output_tokens,
            usage.cache_read_tokens,
            usage.cache_write_tokens,
        ];
        let total = usage.reply.as_ref().map_or_else(
            || parts.into_iter().fold(0, u64::saturating_add),
            |reply| reply.total,
        );
        let zero = total == 0 && parts.iter().all(|part| *part == 0);
        if zero {
            self.unreported_turns = self.unreported_turns.saturating_add(1);
        }
        self.total = self.total.saturating_add(total);
        self.input = self.input.saturating_add(usage.input_tokens);
        self.output = self.output.saturating_add(usage.output_tokens);
        self.cache_read = self.cache_read.saturating_add(usage.cache_read_tokens);
        self.cache_write = self.cache_write.saturating_add(usage.cache_write_tokens);
        if let Some(thinking) = usage.reply.as_ref().and_then(|reply| reply.thinking) {
            self.thought = Some(self.thought.unwrap_or(0).saturating_add(thinking));
        }
        let model_rows = usage.reply.as_ref().map(|reply| reply.models.as_slice());
        if let Some(rows) = model_rows.filter(|rows| !rows.is_empty()) {
            for row in rows {
                let entry = self
                    .by_model
                    .entry((agent.to_owned(), model_name(&row.name)))
                    .or_default();
                entry.total = entry.total.saturating_add(row.total);
            }
        } else if let Some(model) = model.filter(|model| !model.trim().is_empty()) {
            let entry = self
                .by_model
                .entry((agent.to_owned(), model_name(model)))
                .or_default();
            entry.total = entry.total.saturating_add(total);
            entry.input = entry.input.saturating_add(usage.input_tokens);
            entry.output = entry.output.saturating_add(usage.output_tokens);
            entry.cache_read = entry.cache_read.saturating_add(usage.cache_read_tokens);
            entry.cache_write = entry.cache_write.saturating_add(usage.cache_write_tokens);
        }
    }

    pub fn add(&mut self, other: &Self) {
        self.total = self.total.saturating_add(other.total);
        self.input = self.input.saturating_add(other.input);
        self.output = self.output.saturating_add(other.output);
        self.cache_read = self.cache_read.saturating_add(other.cache_read);
        self.cache_write = self.cache_write.saturating_add(other.cache_write);
        if let Some(thought) = other.thought {
            self.thought = Some(self.thought.unwrap_or(0).saturating_add(thought));
        }
        self.unreported_turns = self.unreported_turns.saturating_add(other.unreported_turns);
        for (key, row) in &other.by_model {
            let entry = self.by_model.entry(key.clone()).or_default();
            entry.total = entry.total.saturating_add(row.total);
            entry.input = entry.input.saturating_add(row.input);
            entry.output = entry.output.saturating_add(row.output);
            entry.cache_read = entry.cache_read.saturating_add(row.cache_read);
            entry.cache_write = entry.cache_write.saturating_add(row.cache_write);
        }
    }

    pub fn is_empty(&self) -> bool {
        self.total == 0
            && self.input == 0
            && self.output == 0
            && self.cache_read == 0
            && self.cache_write == 0
            && self.unreported_turns == 0
    }

    pub fn json(&self) -> Value {
        let mut models: Vec<(&(String, String), &ModelTotal)> = self.by_model.iter().collect();
        models
            .sort_by(|(a_key, a), (b_key, b)| b.total.cmp(&a.total).then_with(|| a_key.cmp(b_key)));
        let models: Vec<Value> = models
            .into_iter()
            .take(32)
            .map(|((agent, model), row)| {
                json!({
                    "agent": agent,
                    "model": model,
                    "total": row.total,
                    "input": row.input,
                    "output": row.output,
                    "cacheRead": row.cache_read,
                    "cacheWrite": row.cache_write,
                })
            })
            .collect();
        let mut out = json!({
            "total": self.total,
            "input": self.input,
            "output": self.output,
            "cacheRead": self.cache_read,
            "cacheWrite": self.cache_write,
            "unreportedTurns": self.unreported_turns,
        });
        if let Some(thought) = self.thought {
            out["thought"] = json!(thought);
        }
        if !models.is_empty() {
            out["byModel"] = json!(models);
        }
        out
    }
}

fn thread_totals(
    turns: &[Turn],
    threads: &HashMap<String, loft_protocol::Thread>,
) -> BTreeMap<String, TokenTotals> {
    let mut totals: BTreeMap<String, TokenTotals> = BTreeMap::new();
    for turn in turns {
        let Some(usage) = &turn.usage else { continue };
        let thread = threads.get(turn.thread_id.as_str());
        let agent = turn
            .harness
            .as_ref()
            .map(|h| h.as_str())
            .or_else(|| thread.map(|t| t.harness.as_str()))
            .unwrap_or("unknown")
            .to_owned();
        let model = turn
            .model
            .clone()
            .or_else(|| thread.and_then(|t| t.model.clone()));
        totals
            .entry(turn.thread_id.as_str().to_owned())
            .or_default()
            .add_usage(usage, &agent, model.as_deref());
    }
    totals
}

fn project_totals(
    turns: &[Turn],
    threads: &HashMap<String, loft_protocol::Thread>,
) -> BTreeMap<String, TokenTotals> {
    let per_thread = thread_totals(turns, threads);
    let mut projects: BTreeMap<String, TokenTotals> = BTreeMap::new();
    for (thread_id, totals) in &per_thread {
        let Some(thread) = threads.get(thread_id) else {
            continue;
        };
        projects
            .entry(thread.project_id.as_str().to_owned())
            .or_default()
            .add(totals);
    }
    projects
}

/// The report for `turns` (with usage), days local to `offset_min`: all
/// time in `total`; everything else over local days `from..=to` (`from` no
/// earlier than the first turn; unset: since the first turn, up to today).
/// Ranges longer than [`DAILY_UP_TO`] days get a bar a week.
fn report(
    turns: &[Turn],
    threads: &HashMap<String, loft_protocol::Thread>,
    projects: &HashMap<String, String>,
    now: i64,
    offset_min: i32,
    (from, to): (Option<i64>, Option<i64>),
) -> Value {
    use std::collections::HashSet;
    let offset = i64::from(offset_min) * 60_000;
    let day_of = |ms: i64| (ms + offset).div_euclid(DAY_MS);
    let today = day_of(now);
    let first_turn = turns
        .iter()
        .filter(|t| t.usage.is_some())
        .map(|t| day_of(t.started_at_ms))
        .min()
        .unwrap_or(today);
    // (Whoever asks may be ahead of this computer's day.)
    let last = to.unwrap_or(today).min(today + 1);
    let first = from.unwrap_or(first_turn).max(first_turn).min(last);
    let bucket = if last - first + 1 > DAILY_UP_TO { 7 } else { 1 };

    let mut total = Sum::default();
    let mut range = Sum::default();
    let mut range_threads = HashSet::new();
    let mut active_days = HashSet::new();
    // Bucket → agent → sum.
    let mut per_day: HashMap<i64, HashMap<String, Sum>> = HashMap::new();
    let mut agents: HashMap<String, (Sum, Value)> = HashMap::new();
    let mut agent_threads: HashMap<String, HashSet<&str>> = HashMap::new();
    let mut models: HashMap<String, (Sum, Value)> = HashMap::new();
    let mut by_project: HashMap<String, (Sum, Value)> = HashMap::new();
    let mut by_thread: HashMap<String, (Sum, Value)> = HashMap::new();
    let mut first_ms: Option<i64> = None;
    for turn in turns {
        let Some(u) = &turn.usage else { continue };
        let at = turn.started_at_ms;
        first_ms = Some(first_ms.map_or(at, |f| f.min(at)));
        let thread = threads.get(turn.thread_id.as_str());
        // The model that ran the turn; older turns: the thread's setting.
        let model = turn
            .model
            .clone()
            .or_else(|| thread.and_then(|t| t.model.clone()))
            .map(|m| model_name(&m));
        total.add(u);
        let day = day_of(at);
        if day < first || day > last {
            continue;
        }
        range.add(u);
        range_threads.insert(turn.thread_id.as_str());
        active_days.insert(day);
        let agent = turn
            .harness
            .as_ref()
            .map(|h| h.as_str())
            .or_else(|| thread.map(|t| t.harness.as_str()))
            .unwrap_or("unknown")
            .to_owned();
        per_day
            .entry((day - first) / bucket)
            .or_default()
            .entry(agent.clone())
            .or_default()
            .add(u);
        agents
            .entry(agent.clone())
            .or_insert_with(|| (Sum::default(), json!({})))
            .0
            .add(u);
        agent_threads
            .entry(agent.clone())
            .or_default()
            .insert(turn.thread_id.as_str());
        // `default`: the agent's own choice, never named.
        let model = model.unwrap_or_else(|| "default".into());
        models
            .entry(format!("{agent}/{model}"))
            .or_insert_with(|| (Sum::default(), json!({ "agent": agent, "model": model })))
            .0
            .add(u);
        if let Some(t) = thread {
            let pid = t.project_id.as_str().to_owned();
            let name = projects.get(&pid).cloned().unwrap_or_default();
            by_project
                .entry(pid)
                .or_insert_with(|| (Sum::default(), json!({ "name": name })))
                .0
                .add(u);
            by_thread
                .entry(t.id.as_str().to_owned())
                .or_insert_with(|| {
                    (
                        Sum::default(),
                        json!({ "title": t.title, "agent": t.harness, "project": name }),
                    )
                })
                .0
                .add(u);
        }
    }
    for (agent, (_, extra)) in agents.iter_mut() {
        extra["threads"] = json!(agent_threads.get(agent).map_or(0, HashSet::len));
    }
    let days_json: Vec<Value> = (0..=(last - first) / bucket)
        .map(|b| {
            let split = per_day.remove(&b).unwrap_or_default();
            let mut sum = Sum::default();
            for s in split.values() {
                sum.merge(s);
            }
            let mut v = sum.json();
            // Days since the epoch, local; the client names the date.
            v["day"] = json!(first + b * bucket);
            v["span"] = json!(bucket);
            v["agents"] = split.into_iter().map(|(a, s)| (a, s.json())).collect();
            v
        })
        .collect();
    json!({
        "today": today,
        "from_day": first,
        "to_day": last,
        "first_ms": first_ms,
        "total": total.json(),
        "range": range.json(),
        "threads": range_threads.len(),
        "active_days": active_days.len(),
        "days": days_json,
        "agents": ranked(agents, 16),
        "models": ranked(models, 50),
        "projects": ranked(by_project, 50),
        "top_threads": ranked(by_thread, 50),
    })
}

impl Core {
    pub(crate) fn usage_report(
        &self,
        utc_offset_min: i32,
        from_day: Option<i64>,
        to_day: Option<i64>,
    ) -> CoreResult<Response> {
        let (turns, threads, projects) =
            self.with_store(|s| Ok((s.turns_with_usage()?, s.threads()?, s.projects()?)))?;
        let threads = threads
            .into_iter()
            .map(|t| (t.id.as_str().to_owned(), t))
            .collect();
        let projects = projects
            .into_iter()
            .map(|p| (p.id.as_str().to_owned(), p.name))
            .collect();
        let mut value = report(
            &turns,
            &threads,
            &projects,
            loft_store::now_ms(),
            utc_offset_min,
            (from_day, to_day),
        );
        let per_thread = thread_totals(&turns, &threads);
        let per_project = project_totals(&turns, &threads);
        let mut all = TokenTotals::default();
        for totals in per_thread.values() {
            all.add(totals);
        }
        let projects_json: Vec<Value> = per_project
            .iter()
            .map(|(id, totals)| {
                let name = projects.get(id).cloned().unwrap_or_default();
                json!({ "id": id, "name": name, "totals": totals.json() })
            })
            .collect();
        let threads_json: Vec<Value> = per_thread
            .iter()
            .map(|(id, totals)| {
                let thread = threads.get(id);
                json!({
                    "id": id,
                    "title": thread.map(|t| t.title.clone()).unwrap_or_default(),
                    "project": thread.map(|t| t.project_id.as_str().to_owned()).unwrap_or_default(),
                    "totals": totals.json(),
                })
            })
            .collect();
        value["token_totals"] = json!({
            "all": all.json(),
            "projects": projects_json,
            "threads": threads_json,
        });
        Ok(Response::Json { value })
    }

    /// Cumulative normalized token totals for one chat.
    pub fn thread_token_totals(&self, thread_id: &ThreadId) -> CoreResult<TokenTotals> {
        let (turns, threads) = self.with_store(|s| Ok((s.turns_with_usage()?, s.threads()?)))?;
        let threads = threads
            .into_iter()
            .map(|t| (t.id.as_str().to_owned(), t))
            .collect::<HashMap<_, _>>();
        Ok(thread_totals(&turns, &threads)
            .remove(thread_id.as_str())
            .unwrap_or_default())
    }

    /// Cumulative normalized token totals for one project (its coordinator and every thread).
    pub fn project_token_totals(
        &self,
        project_id: &loft_protocol::ProjectId,
    ) -> CoreResult<TokenTotals> {
        let (turns, threads) = self.with_store(|s| Ok((s.turns_with_usage()?, s.threads()?)))?;
        let threads = threads
            .into_iter()
            .map(|t| (t.id.as_str().to_owned(), t))
            .collect::<HashMap<_, _>>();
        Ok(project_totals(&turns, &threads)
            .remove(project_id.as_str())
            .unwrap_or_default())
    }

    /// Cumulative normalized token totals across every project on this computer.
    pub fn all_token_totals(&self) -> CoreResult<TokenTotals> {
        let (turns, threads) = self.with_store(|s| Ok((s.turns_with_usage()?, s.threads()?)))?;
        let threads = threads
            .into_iter()
            .map(|t| (t.id.as_str().to_owned(), t))
            .collect::<HashMap<_, _>>();
        let mut all = TokenTotals::default();
        for totals in thread_totals(&turns, &threads).values() {
            all.add(totals);
        }
        Ok(all)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use loft_protocol::{HarnessId, ProjectId, ThreadId, Tokens, TurnId, TurnStatus};

    fn turn(thread: &ThreadId, at: i64, tokens: u64, cost: Option<f64>) -> Turn {
        Turn {
            id: TurnId::new(),
            thread_id: thread.clone(),
            ordinal: 1,
            status: TurnStatus::Completed,
            started_at_ms: at,
            ended_at_ms: Some(at + 1),
            usage: Some(Usage {
                input_tokens: tokens,
                output_tokens: 10,
                cache_read_tokens: 0,
                cache_write_tokens: 0,
                cost_usd: cost,
                duration_ms: Some(1000),
                at_rates: cost.is_some(),
                ..Usage::default()
            }),
            error: None,
            checkpoint_before: None,
            checkpoint_after: None,
            native_turn: None,
            acted: false,
            most: None,
            changes: None,
            context: None,
            model: None,
            harness: None,
        }
    }

    #[test]
    fn adds_up_by_day_agent_and_thread() {
        let project = ProjectId::new();
        let mk = |harness: &str, title: &str| {
            let mut t: loft_protocol::Thread = serde_json::from_value(json!({
                "id": ThreadId::new(), "project_id": project, "title": title,
                "harness": harness, "cwd": "/", "model": null, "status": "idle",
                "created_at_ms": 0, "updated_at_ms": 0,
                "workspace": {"kind": "local"},
            }))
            .unwrap();
            t.harness = HarnessId(harness.into());
            t
        };
        let a = mk("claude", "A");
        let mut b = mk("codex", "B");
        // Codex reports no cost: its turns have none, whatever the model.
        b.model = Some("openai/GPT-5.5[1m]".into());
        let now = 100 * DAY_MS + 3_600_000;
        let turns = vec![
            turn(&a.id, now - 2 * DAY_MS, 100, Some(0.5)),
            turn(&a.id, now, 200, Some(0.25)),
            turn(&b.id, now, 1000, None),
            // Long before the window: in the total, not in the days.
            turn(&b.id, now - 90 * DAY_MS, 5, None),
        ];
        let threads = [&a, &b]
            .iter()
            .map(|t| (t.id.as_str().to_owned(), (*t).clone()))
            .collect();
        let projects = [(project.as_str().to_owned(), "proj".to_owned())].into();
        let r = report(&turns, &threads, &projects, now, 0, (Some(100 - 6), None));
        assert_eq!(r["total"]["turns"], 4);
        assert_eq!(r["total"]["tokens"], 100 + 200 + 1000 + 5 + 40);
        assert_eq!(r["total"]["cost"], 0.75);
        assert_eq!(r["range"]["turns"], 3);
        assert_eq!(r["days"][6]["agents"]["codex"]["tokens"], 1010);
        assert_eq!(r["agents"][0]["threads"], 1);
        assert_eq!(r["days"].as_array().unwrap().len(), 7);
        assert_eq!(r["days"][6]["tokens"], 200 + 1000 + 20);
        assert_eq!(r["days"][4]["tokens"], 110);
        // Codex says no cost, and leads: it used more tokens.
        assert_eq!(r["agents"][0]["key"], "codex");
        assert_eq!(r["top_threads"][1]["title"], "A");
        let codex = &r["top_threads"][0];
        assert_eq!(codex["cost"], Value::Null);
        assert_eq!(
            (&codex["at_rates"], &r["agents"][1]["at_rates"]),
            (&json!(false), &json!(true))
        );
        assert_eq!(r["models"][0]["model"], "gpt-5.5");
        assert_eq!(r["projects"][0]["name"], "proj");
        assert_eq!(r["active_days"], 2);
        assert_eq!(r["threads"], 2);
        // All time starts at the first turn, a bar a day up to 120 days…
        let all = report(&turns, &threads, &projects, now, 0, (None, None));
        assert_eq!(all["from_day"], 10);
        assert_eq!(all["days"].as_array().unwrap().len(), 91);
        assert_eq!(all["agents"][0]["turns"], 2);
        // …and a bar a week past that.
        let mut longer = turns.clone();
        longer.push(turn(&b.id, now - 200 * DAY_MS, 5, None));
        let weekly = report(&longer, &threads, &projects, now, 0, (Some(-5000), None));
        assert_eq!(weekly["from_day"], -100);
        assert_eq!(weekly["days"][0]["span"], 7);
        assert_eq!(weekly["days"].as_array().unwrap().len(), 29);
    }

    /// What an agent said it counted, as the engine keeps it, after `was`.
    fn settled(
        was: Option<Box<ChatCount>>,
        reply: Option<u64>,
        whole: Option<Box<ChatCount>>,
    ) -> Option<Box<ChatCount>> {
        settled_in("one", was, reply, whole)
    }

    fn settled_in(
        conversation: &str,
        was: Option<Box<ChatCount>>,
        reply: Option<u64>,
        whole: Option<Box<ChatCount>>,
    ) -> Option<Box<ChatCount>> {
        let mut usage = Usage {
            reply: reply.map(all),
            whole,
            ..Usage::default()
        };
        let before = Before {
            whole: was,
            had_another: false,
        };
        settle(&mut usage, Some(conversation), &before);
        usage.whole
    }

    fn all(total: u64) -> Tokens {
        Tokens {
            total,
            ..Tokens::default()
        }
    }

    fn whole(total: u64, cost: Option<f64>) -> Option<Box<ChatCount>> {
        Some(Box::new(ChatCount {
            tokens: Some(all(total)),
            cost_usd: cost,
            at_rates: false,
            conversation: Some("one".into()),
        }))
    }

    /// OpenCode says nothing was the cost of what its Go plan paid for: then
    /// all that comes after is spent.
    #[test]
    fn a_plan_that_said_no_price_leaves_the_rest_spent() {
        let turn = |cost, at_rates| Usage {
            whole: whole(10, Some(cost)),
            cost_usd: Some(cost),
            at_rates,
            ..Usage::default()
        };
        let mut plan = turn(0., true);
        let first = Before {
            whole: None,
            had_another: false,
        };
        settle(&mut plan, Some("one"), &first);
        assert_eq!(loft_protocol::ChatUse::said(&plan).cost_usd, None);
        let mut sum = Sum::default();
        sum.add(&plan);
        assert_eq!((sum.cost, sum.at_rates), (None, false));
        let mut paid = turn(0.5, false);
        let before = Before {
            whole: plan.whole,
            had_another: false,
        };
        settle(&mut paid, Some("one"), &before);
        let said = loft_protocol::ChatUse::said(&paid);
        assert_eq!((said.cost_usd, said.at_rates), (Some(0.5), false));
    }

    /// On a plan first, then with a key.
    #[test]
    fn a_whole_cost_is_spent_only_if_all_of_it_was() {
        let mut last = None;
        for (cost, at_rates, is_whole_at_rates) in
            [(0.1, false, false), (5., true, true), (5.1, false, true)]
        {
            let mut usage = Usage {
                reply: Some(all(1)),
                whole: whole(10, Some(cost)),
                at_rates,
                ..Usage::default()
            };
            let before = Before {
                whole: last,
                had_another: false,
            };
            settle(&mut usage, Some("one"), &before);
            let said = loft_protocol::ChatUse::said(&usage);
            assert_eq!(
                (said.cost_usd, said.at_rates),
                (Some(cost), is_whole_at_rates)
            );
            assert_eq!(usage.at_rates, at_rates, "the turn's own is its own");
            last = usage.whole;
        }
    }

    #[test]
    fn a_count_is_the_whole_chat_s_only_while_it_is_of_one_conversation() {
        let nothing = Some(Box::default());
        // The chat's first turn, and more of it.
        let first = whole(10, Some(0.5));
        assert_eq!(settled(None, Some(10), first.clone()), first);
        let more = whole(30, Some(0.7));
        assert_eq!(settled(first.clone(), Some(20), more.clone()), more);
        // It went on in another one, however much it used there.
        let other = settled_in("two", first.clone(), Some(20), more.clone());
        assert_eq!(other, nothing);
        // It counts from the beginning again.
        for less in [whole(9, Some(0.6)), whole(11, Some(0.1))] {
            assert_eq!(settled(first.clone(), Some(3), less), nothing);
        }
        // Once it isn't the chat's, it never is again.
        assert_eq!(settled(nothing.clone(), Some(9), more), nothing);
        assert_eq!(settled(nothing.clone(), Some(9), None), nothing);
    }

    #[test]
    fn a_command_that_took_no_tokens_is_no_reply() {
        let was = whole(10, None);
        assert_eq!(settled(was.clone(), None, was.clone()), None);
        // Not known how much it took, but it did.
        let more = whole(11, None);
        assert_eq!(settled(was, None, more.clone()), more);
    }

    /// Turns from before the agents' own counts were kept.
    #[test]
    fn an_old_cost_is_not_said_to_have_been_spent() {
        let sum = |cost: f64, reply: Option<Tokens>| {
            let mut sum = Sum::default();
            sum.add(&Usage {
                cost_usd: Some(cost),
                reply,
                ..Usage::default()
            });
            (sum.cost, sum.at_rates)
        };
        assert_eq!(sum(0.5, None), (Some(0.5), true));
        assert_eq!(sum(0., None), (None, false), "no agent said that");
        assert_eq!(sum(0.5, Some(all(1))), (Some(0.5), false));
        assert_eq!(sum(0., Some(all(1))), (Some(0.), false));
    }

    #[test]
    fn no_report_is_without_end() {
        let now = 100 * DAY_MS;
        let mut huge = turn(&ThreadId::new(), now, u64::MAX, None);
        huge.usage.as_mut().unwrap().duration_ms = Some(u64::MAX);
        let turns = [huge.clone(), huge];
        let (threads, projects) = Default::default();
        let range = (Some(i64::MIN), Some(i64::MAX));
        let r = report(&turns, &threads, &projects, now, 0, range);
        assert_eq!(r["days"].as_array().unwrap().len(), 2);
        assert_eq!(r["total"]["tokens"], u64::MAX);
    }
    #[test]
    fn token_totals_add_up_per_thread_and_project() {
        let project = ProjectId::new();
        let a = ThreadId::new();
        let b = ThreadId::new();
        let one = |thread: &ThreadId, tokens: u64, reply: Option<u64>| {
            let mut t = turn(thread, 0, tokens, None);
            let usage = t.usage.as_mut().unwrap();
            usage.output_tokens = 0;
            usage.reply = reply.map(|total| Tokens {
                total,
                ..Tokens::default()
            });
            t
        };
        let turns = vec![one(&a, 100, None), one(&a, 50, Some(50)), one(&b, 0, None)];
        let mk = |id: &ThreadId, title: &str| {
            let mut thread: loft_protocol::Thread = serde_json::from_value(json!({
                "id": id, "project_id": project, "title": title,
                "harness": "claude", "cwd": "/", "model": null, "status": "idle",
                "created_at_ms": 0, "updated_at_ms": 0,
                "workspace": {"kind": "local"},
            }))
            .unwrap();
            thread.harness = HarnessId("claude".into());
            thread
        };
        let threads: HashMap<String, loft_protocol::Thread> = HashMap::from([
            (a.as_str().to_owned(), mk(&a, "A")),
            (b.as_str().to_owned(), mk(&b, "B")),
        ]);
        let totals = thread_totals(&turns, &threads);
        assert_eq!(totals[a.as_str()].total, 150);
        assert_eq!(totals[a.as_str()].unreported_turns, 0);
        assert_eq!(totals[b.as_str()].total, 0);
        assert_eq!(totals[b.as_str()].unreported_turns, 1);
        let projects = project_totals(&turns, &threads);
        assert_eq!(projects[project.as_str()].total, 150);
        assert_eq!(projects[project.as_str()].unreported_turns, 1);
    }
}
