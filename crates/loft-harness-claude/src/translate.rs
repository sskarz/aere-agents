// Changed for Aere Agents.
//! Pure translation of Claude Code stream-json into canonical harness events.
//!
//! No I/O lives here, so recorded CLI transcripts (`fixtures/`) can be replayed
//! in tests. Unknown message types are ignored (tolerant parsing, PLAN §2.10).

mod earlier;
pub use earlier::{Backwards, spoken};

use loft_harness::counts::{Counts, add_models, claude_models, dollars};
use loft_harness::modes::{Picked, fits, fitting, line, no_more_than, unpicked};
use loft_harness::{Asked, HarnessEvent, ToolResult, says_nothing};
use loft_protocol::{
    ChatCount, ContextUse, DecisionKind, DeltaChannel, ItemBody, ItemStatus, ModeInfo, ModelTokens,
    NoticeLevel, PermissionMode, Question, QuestionOption, RequestKind, RequestReply, ToolKind,
    TurnStatus, Usage,
};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};

/// What the translator wants done: emit an event, or write a line to stdin.
#[derive(Debug, Clone)]
pub enum Out {
    Event(HarnessEvent),
    Send(Value),
    /// The answer to a query sent with [`Translator::query`].
    Reply {
        request_id: String,
        result: Result<Value, String>,
    },
}

#[derive(Debug, Clone)]
struct PendingApproval {
    /// Claude's own id for the request, echoed back.
    request_id: String,
    /// The tool asking (`AskUserQuestion` and `ExitPlanMode` answer
    /// differently).
    tool: String,
    input: Value,
    suggestions: Vec<Value>,
    tool_use_id: Option<String>,
}

/// A `show_ui` call whose input is arriving: shown as it is written
/// (ADR-0018), so its item starts before its input is whole.
#[derive(Debug)]
struct ViewCall {
    /// The tool call's id (the item's native id).
    id: String,
    /// The input's JSON as far as it has come.
    json: String,
    /// How much of it the last update covered.
    sent: usize,
}

/// A view being written is passed on each time this much more has come.
const VIEW_STEP: usize = 240;

#[derive(Debug, Default)]
pub struct Translator {
    /// The mode that was picked, and what Claude was told for it (`None`:
    /// nothing, it works as it does by itself).
    picked: Picked,
    told: Option<String>,
    /// What the thread shows for it: that, or the mode that stands in for it.
    shown: Picked,
    /// The modes this Claude Code is known to have.
    modes: Vec<ModeInfo>,
    /// It was started to go on with a chat, and has said nothing in it yet.
    pub(crate) comes_back: bool,
    /// The mode it says it is in.
    mode_now: Option<String>,
    /// The one it was started with.
    began_in: Option<String>,
    /// A plan was approved, so it leaves the mode for planning, and where to
    /// it is told next.
    plan_approved: bool,
    /// Said to Claude next to its own system prompt.
    pub(crate) instructions: Option<String>,
    /// Our `initialize`, until it is answered: with the mode it started in.
    init_query: Option<String>,
    /// Switches to a mode that aren't answered, oldest first.
    mode_queries: Vec<(String, String)>,
    /// Why it gets no messages: it isn't in the mode that was picked.
    mode_blocked: Option<String>,
    /// Messages that wait until it is known which mode it is in, and which
    /// of them begins the turn, if one does.
    held: Vec<(String, Vec<(String, String)>)>,
    turn_held: Option<usize>,
    /// How full the main conversation's context is, as last reported.
    context: Option<ContextUse>,
    /// (api message id, block index) → (native item id, channel).
    open_blocks: HashMap<(String, u64), (String, DeltaChannel)>,
    /// Message ids whose text/thinking was streamed via `stream_event`.
    streamed_messages: HashSet<String>,
    /// Tool calls started but without a result yet → their subagent (the
    /// Agent call they run under), if any.
    open_tools: HashMap<String, Option<String>>,
    /// Subagent calls whose item is open. One run in the foreground ends
    /// with the call's result; one launched in the background gets only a
    /// receipt as its result and ends when Claude says its task did.
    agents: HashSet<String>,
    /// Views being written (`show_ui` calls whose input is still
    /// streaming), by (api message id, block index).
    view_calls: HashMap<(String, u64), ViewCall>,
    /// Tool calls the user denied (their error result becomes `Declined`).
    denied_tools: HashSet<String>,
    pending: Asked<PendingApproval>,
    /// Control requests whose answer someone is waiting for.
    queries: HashSet<String>,
    /// Agent tool call id → the task id Claude runs it as (to stop it).
    tasks: HashMap<String, String>,
    /// Subagent task id → the Agent tool call that launched it, for the
    /// whole session. A subagent sent a message after it was stopped or
    /// finished starts again under the same task id, but Claude names the
    /// `SendMessage` call as its tool call; its item is the Agent call's.
    agent_tasks: HashMap<String, String>,
    /// Tasks started and not yet finished: task id → what it is.
    open_tasks: std::collections::BTreeMap<String, String>,
    interrupt_requested: bool,
    /// Plan limits Claude said are used up (`rate_limit_event`), by which
    /// limit, with when each resets (ms) if it said.
    limits_hit: HashMap<String, Option<i64>>,
    /// An answer in this turn was refused for a rate limit.
    refused_for_limit: bool,
    /// Or because nobody is signed in, or not any more.
    refused_signed_out: bool,
    /// What Claude Code said in place of an answer it couldn't get (an
    /// `assistant` line with `error` set: signed out, refused, …). The
    /// turn's failure says the same, so it isn't shown as a reply too.
    error_said: Option<String>,
    turn_active: bool,
    next_request: u64,
    /// Messages sent and not yet echoed back (`--replay-user-messages`),
    /// oldest first: `true` for one sent into a running turn, and its text.
    unechoed: std::collections::VecDeque<(bool, String)>,
    /// Whether Claude echoes our messages (older CLIs may not).
    echoes: bool,
    /// Claude's running cost for the session as the current turn began. It
    /// reports a total, one that a resumed session picks up where it left
    /// off, so a turn's own cost is what the total grew by. `None` while
    /// that isn't known.
    cost_before: Option<f64>,
    /// Our question for that total, asked as the session starts.
    cost_query: Option<String>,
    /// It said that the account is on no plan. It says so too when it was
    /// given a plan's token.
    says_no_plan: bool,
    /// It works with an API key.
    has_key: bool,
    /// The keys it was started with.
    pub(crate) given: crate::pay::Given,
    /// Whether Claude has produced anything in this process: a total that
    /// arrives after that may already count some of the first turn.
    replied: bool,
    /// What the turn used before a message sent mid-turn made it go on.
    /// Claude ends one part and starts the next, with a result for each.
    carried: Option<Used>,
    /// Claude finished its part and the turn is held open only for a
    /// message it hasn't echoed yet. Stopping then gets no result back.
    awaiting_echo: bool,
    /// The result that left the turn waiting for an echo, with what the
    /// turn had used before it: ends the turn if the echo never comes.
    parked_result: Option<(Value, Option<Used>)>,
    /// The "Compacting…" line while Claude summarizes the conversation
    /// (its native item id): open until Claude says how it went.
    compacting: Option<String>,
    /// Our question after a compaction, for how full the context is now,
    /// and how full Claude said it was before.
    compact_query: Option<(String, Option<u64>)>,
    /// A turn's result that arrived ahead of that answer (Claude ends a
    /// `/compact` turn first): kept until the answer, so the turn ends
    /// knowing how full the context is.
    held_result: Option<Value>,
    /// Calls of Claude's scheduling tools without a result yet → the tool.
    scheduling: HashMap<String, String>,
    /// Jobs Claude set for itself that live in this process, by id, with
    /// when each runs (ms) if it runs only once and Claude said when.
    jobs: HashMap<String, Option<i64>>,
    /// Our question for a name for the conversation.
    name_query: Option<String>,
}

/// The tools Claude sets itself to work again with, and [`WAKEUP_JOB`] for
/// the one that has no id of its own.
const SCHEDULING_TOOLS: [&str; 3] = ["CronCreate", "CronDelete", "ScheduleWakeup"];
const WAKEUP_JOB: &str = "wakeup";

/// How much of the first message a name is asked for with.
const MAX_NAME_CHARS: usize = 4_000;

impl Translator {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn turn_active(&self) -> bool {
        self.turn_active
    }

    /// Whether a turn's result is waiting for an answer from Claude
    /// (see `held_result`).
    pub fn holding_result(&self) -> bool {
        self.held_result.is_some()
    }

    /// The answer didn't come: end the turn without it.
    pub fn release_result(&mut self) -> Vec<Out> {
        self.compact_query = None;
        match self.held_result.take() {
            Some(result) => self.on_result(&result),
            None => vec![],
        }
    }

    /// Whether the turn is held open only for a message Claude hasn't
    /// echoed yet (Claude itself is idle).
    pub fn awaiting_echo(&self) -> bool {
        self.awaiting_echo
    }

    /// The echo didn't come: Claude is idle, so the turn is over. Without
    /// this a missed echo keeps the turn "running" until it is stopped,
    /// and every message after it lands in that same turn.
    pub fn give_up_echo(&mut self) -> Vec<Out> {
        if !std::mem::take(&mut self.awaiting_echo) {
            return vec![];
        }
        let Some((result, before)) = self.parked_result.take() else {
            return vec![];
        };
        tracing::warn!(
            unechoed = self.unechoed.len(),
            "claude went idle without taking in a message it was sent; ending the turn"
        );
        self.unechoed.clear();
        self.carried = before;
        self.on_result(&result)
    }

    fn next_request_id(&mut self) -> String {
        self.next_request += 1;
        format!("loft_{}", self.next_request)
    }

    // -- outgoing -----------------------------------------------------------

    /// The mode of a session that starts, and Claude's name for it to start
    /// it with.
    pub fn starts_in(&mut self, picked: Picked, modes: Vec<ModeInfo>) {
        self.told = start_mode(&picked, &modes);
        self.began_in.clone_from(&self.told);
        self.shown.clone_from(&picked);
        self.picked = picked;
        self.modes = modes;
    }

    pub fn initialize(&mut self) -> Value {
        let id = self.next_request_id();
        self.init_query = Some(id.clone());
        let mut request = json!({"subtype": "initialize", "hooks": null});
        // Not in its arguments, which every account on the computer can read.
        if let Some(text) = &self.instructions {
            request["appendSystemPrompt"] = json!(text);
        }
        json!({"type": "control_request", "request_id": id, "request": request})
    }

    /// Ask what the session has cost so far. Sent once, before the first
    /// prompt: Claude answers it before it runs anything. `skip_behaviors`
    /// skips the local transcript scan (we only need `session.total_cost_usd`).
    pub fn ask_cost_so_far(&mut self) -> Value {
        let id = self.next_request_id();
        self.cost_query = Some(id.clone());
        json!({
            "type": "control_request",
            "request_id": id,
            "request": {"subtype": "get_usage", "skip_behaviors": true}
        })
    }

    pub fn start_turn(&mut self, text: &str) -> Vec<Out> {
        self.start_turn_with(text, &[])
    }

    /// A prompt with images, given as `(mime, base64)`.
    pub fn start_turn_with(&mut self, text: &str, images: &[(String, String)]) -> Vec<Out> {
        if self.finding_mode() {
            self.turn_held = Some(self.held.len());
            self.held.push((text.to_owned(), images.to_vec()));
            self.turn_active = true;
            self.interrupt_requested = false;
            return vec![Out::Event(HarnessEvent::TurnStarted)];
        }
        if let Some(why) = self.mode_blocked.clone() {
            let mut out = vec![Out::Event(HarnessEvent::TurnStarted)];
            out.extend(not_run(why));
            return out;
        }
        self.turn_active = true;
        self.interrupt_requested = false;
        self.awaiting_echo = false;
        self.unechoed.push_back((false, text.to_owned()));
        let content = if images.is_empty() {
            json!(text)
        } else {
            let mut blocks: Vec<Value> = images
                .iter()
                .map(|(mime, data)| {
                    json!({"type": "image", "source": {"type": "base64", "media_type": mime, "data": data}})
                })
                .collect();
            blocks.push(json!({"type": "text", "text": text}));
            Value::Array(blocks)
        };
        vec![
            Out::Send(json!({
                "type": "user",
                "message": {"role": "user", "content": content},
            })),
            Out::Event(HarnessEvent::TurnStarted),
        ]
    }

    /// A message for the running turn: Claude takes it in at its next step
    /// (the same turn goes on).
    pub fn steer_with(&mut self, text: &str, images: &[(String, String)]) -> Vec<Out> {
        if !self.turn_active {
            return self.start_turn_with(text, images);
        }
        if self.finding_mode() {
            self.held.push((text.to_owned(), images.to_vec()));
            return vec![];
        }
        if self.mode_blocked.is_some() {
            return vec![not_sent(text)];
        }
        self.unechoed.push_back((true, text.to_owned()));
        let content = if images.is_empty() {
            json!(text)
        } else {
            let mut blocks: Vec<Value> = images
                .iter()
                .map(|(mime, data)| {
                    json!({"type": "image", "source": {"type": "base64", "media_type": mime, "data": data}})
                })
                .collect();
            blocks.push(json!({"type": "text", "text": text}));
            Value::Array(blocks)
        };
        vec![Out::Send(json!({
            "type": "user",
            "message": {"role": "user", "content": content},
        }))]
    }

    /// Ask Claude Code to name the conversation that `text` begins, as its
    /// own terminal app does. A command says nothing about the subject.
    pub fn ask_name(&mut self, text: &str) -> Vec<Out> {
        let text = text.trim();
        if text.is_empty() || text.starts_with('/') {
            return vec![];
        }
        let description: String = text.chars().take(MAX_NAME_CHARS).collect();
        let id = self.next_request_id();
        self.name_query = Some(id.clone());
        vec![Out::Send(json!({
            "type": "control_request", "request_id": id,
            "request": {"subtype": "generate_session_title", "description": description, "persist": true}
        }))]
    }

    /// The messages that wait don't go out. Whether one of them was to begin
    /// the turn; each of the others is named.
    fn drop_held(&mut self) -> (bool, Vec<Out>) {
        let begins = self.turn_held.take();
        let held = std::mem::take(&mut self.held).into_iter().enumerate();
        let others = held.filter(|(n, _)| Some(*n) != begins);
        let out = others.map(|(_, (text, _))| not_sent(&text)).collect();
        (begins.is_some(), out)
    }

    pub fn interrupt(&mut self) -> Vec<Out> {
        if !self.turn_active {
            return vec![];
        }
        let (begins, mut out) = self.drop_held();
        // Claude has nothing of this turn yet.
        if begins {
            self.turn_active = false;
            out.push(Out::Event(HarnessEvent::Unsent));
            out.push(Out::Event(HarnessEvent::TurnCompleted {
                status: TurnStatus::Interrupted,
                usage: None,
                error: None,
            }));
            return out;
        }
        self.interrupt_requested = true;
        let id = self.next_request_id();
        out.push(Out::Send(json!({
            "type": "control_request", "request_id": id, "request": {"subtype": "interrupt"}
        })));
        // Claude is idle, so no result will come to end the turn: end it
        // here, and drop the messages the stop discards.
        if self.awaiting_echo {
            self.awaiting_echo = false;
            self.turn_active = false;
            self.interrupt_requested = false;
            self.unechoed.clear();
            out.extend(self.deny_open(false));
            out.push(Out::Event(HarnessEvent::TurnCompleted {
                status: TurnStatus::Interrupted,
                usage: self.carried.take().map(|used| {
                    let mut usage = used.usage();
                    if let Some((result, _)) = self.parked_result.take() {
                        self.add_whole(&mut usage, &result);
                        usage.cost_usd = self.cost_since(&result);
                    }
                    usage
                }),
                error: None,
            }));
        }
        out
    }

    /// What was added to the conversation's cost until `result`, since this
    /// was last asked.
    fn cost_since(&mut self, result: &Value) -> Option<f64> {
        let total = dollars(result.get("total_cost_usd"))?;
        let before = self.cost_before.replace(total)?;
        // A total below the last one is a count that started over.
        Some(if total >= before {
            total - before
        } else {
            total
        })
    }

    /// What the whole conversation used, as `result` says it. Its subagents
    /// and what it did by itself are in it, and what the conversation used
    /// before it was resumed.
    fn add_whole(&self, usage: &mut Usage, result: &Value) {
        let whole = result.get("modelUsage").and_then(claude_models);
        let whole = ChatCount {
            tokens: whole.and_then(|(counts, models)| counts.tokens(models)),
            cost_usd: dollars(result.get("total_cost_usd")),
            ..ChatCount::default()
        };
        usage.whole = Some(whole)
            .filter(|w| *w != ChatCount::default())
            .map(Box::new);
        // On a plan, what Claude calls a cost is only what the same would cost
        // at API rates. Whether it is on one isn't always known.
        usage.at_rates = !(self.says_no_plan && self.has_key);
    }

    /// Ask Claude for a report; the answer comes back as `Out::Reply`
    /// with the returned request id.
    pub fn query(&mut self, kind: loft_protocol::AgentInfoKind) -> (String, Value) {
        let id = self.next_request_id();
        self.queries.insert(id.clone());
        let subtype = match kind {
            loft_protocol::AgentInfoKind::Context => "get_context_usage",
            loft_protocol::AgentInfoKind::Usage | loft_protocol::AgentInfoKind::Status => {
                "get_usage"
            }
        };
        let v = json!({
            "type": "control_request", "request_id": id,
            "request": {"subtype": subtype}
        });
        (id, v)
    }

    /// Ask only for the plan's limits: without `skip_behaviors` Claude also
    /// reads its old conversations to say what used them up.
    pub fn limits(&mut self) -> (String, Value) {
        let id = self.next_request_id();
        self.queries.insert(id.clone());
        let v = json!({
            "type": "control_request", "request_id": id,
            "request": {"subtype": "get_usage", "skip_behaviors": true}
        });
        (id, v)
    }

    /// Stop the subagent started by tool call `tool_id`.
    pub fn stop_subagent(&mut self, tool_id: &str) -> Vec<Out> {
        let Some(task) = self.tasks.get(tool_id).cloned() else {
            return vec![];
        };
        let id = self.next_request_id();
        vec![Out::Send(json!({
            "type": "control_request", "request_id": id,
            "request": {"subtype": "stop_task", "task_id": task}
        }))]
    }

    pub fn set_model(&mut self, model: Option<&str>) -> Vec<Out> {
        let id = self.next_request_id();
        vec![Out::Send(json!({
            "type": "control_request", "request_id": id,
            "request": {"subtype": "set_model", "model": model.unwrap_or("default")}
        }))]
    }

    #[cfg(test)]
    fn set_mode(&mut self, level: Option<PermissionMode>, id: Option<String>) -> Vec<Out> {
        self.set_picked(Picked {
            level,
            id,
            ..Default::default()
        })
    }

    pub fn set_picked(&mut self, picked: Picked) -> Vec<Out> {
        self.plan_approved = false;
        let mode = start_mode(&picked, &self.modes).unwrap_or_else(|| "default".into());
        self.shown.clone_from(&picked);
        self.picked = picked;
        self.told = Some(mode.clone());
        self.mode_blocked = None;
        let id = self.next_request_id();
        self.mode_queries.push((id.clone(), mode.clone()));
        vec![Out::Send(json!({
            "type": "control_request", "request_id": id,
            "request": {"subtype": "set_permission_mode", "mode": mode}
        }))]
    }

    /// Whether an answer is still to come that says which mode it is in.
    fn finding_mode(&self) -> bool {
        !self.mode_queries.is_empty()
            || (self.init_query.is_some() && (self.told.is_some() || self.picked.open))
    }

    fn mode_named(&self, id: &str) -> ModeInfo {
        let listed = self.modes.iter().find(|m| {
            let listed = m.id.as_deref();
            listed.is_some_and(|m| same_mode(m, id))
        });
        listed.cloned().unwrap_or_else(|| ModeInfo {
            id: Some(id.to_owned()),
            name: line(&loft_harness::modes::name(id), 80),
            level: loft_harness::modes::level(id),
            ..Default::default()
        })
    }

    /// Claude says which mode it is in by itself: checked only if that one
    /// allows more than the one it was told, not when it plans for a while.
    fn mode_said(&mut self, v: &Value) -> Vec<Out> {
        let Some(mode) = str_at(v, "permissionMode").filter(|m| fits(m)) else {
            return vec![];
        };
        let before = self.mode_now.replace(mode.to_owned());
        if self.finding_mode()
            || self.plan_approved
            || before.is_some_and(|before| same_mode(&before, mode))
            || (self.told.is_none() && !self.picked.open)
        {
            return vec![];
        }
        let is = self.mode_named(mode);
        let allowed = self.takes_any_mode()
            || self.told.as_deref().is_some_and(|told| {
                same_mode(mode, told) || no_more_than(&is, &self.mode_named(told))
            });
        if !allowed {
            return self.on_mode(None);
        }
        self.mode_blocked = None;
        // One that allows less than the thread shows is Claude's own affair.
        let now = self.stands_for(&is);
        if now.unsure || now.level > self.shown.level {
            self.show(now)
        } else {
            vec![]
        }
    }

    /// Nobody picked a mode, or the freest one: none is too much.
    fn takes_any_mode(&self) -> bool {
        let full = self.picked.level == Some(PermissionMode::FullAccess);
        self.picked.open || (full && self.picked.id.is_none())
    }

    /// What was picked comes to in Claude's mode `is`.
    fn stands_for(&self, is: &ModeInfo) -> Picked {
        let ids = self.picked.id.as_deref().zip(is.id.as_deref());
        if ids.is_some_and(|(picked, is)| same_mode(picked, is)) {
            self.picked.clone()
        } else {
            self.picked.stands_for(Some(is))
        }
    }

    /// The thread is to show `now`, unless it does.
    fn show(&mut self, now: Picked) -> Vec<Out> {
        if now.same_as(&self.shown) {
            return vec![];
        }
        let asked = std::mem::replace(&mut self.shown, now.clone());
        vec![Out::Event(HarnessEvent::InMode { asked, now })]
    }

    /// Claude said which mode it is in, or `why` it isn't in the one it was
    /// told to: it goes on only in one that surely allows no more.
    fn on_mode(&mut self, why: Option<&str>) -> Vec<Out> {
        if self.finding_mode() {
            return vec![];
        }
        let mut out = Vec::new();
        let told = self.told.clone();
        let now = self
            .mode_now
            .clone()
            .or_else(|| told.clone().filter(|_| why.is_none()));
        let wanted = told.as_deref().map(|id| self.mode_named(id));
        let is = now.as_deref().map(|id| self.mode_named(id));
        let same = |a: &ModeInfo, b: &ModeInfo| {
            a.id.as_deref()
                .zip(b.id.as_deref())
                .is_some_and(|(a, b)| same_mode(a, b))
        };
        let differs = wanted
            .as_ref()
            .filter(|wanted| !is.as_ref().is_some_and(|is| same(is, wanted)));
        if let Some(wanted) = differs {
            let why = match why {
                Some(why) => format!(": {}", line(why, 300)),
                None => " here.".into(),
            };
            let text = format!(
                "Claude Code works in its mode “{}”, not in “{}”{why}",
                is.as_ref().map_or("the one it had", |is| &is.name),
                wanted.name
            );
            if is.as_ref().is_some_and(|is| no_more_than(is, wanted)) {
                if !self.picked.open {
                    out.push(warning(text));
                }
            } else if self.takes_any_mode() {
                out.push(warning(text));
            } else {
                let text = format!("{text} Pick another mode to go on.");
                out.push(warning(text.clone()));
                self.mode_blocked = Some(text);
            }
        }
        if self.mode_blocked.is_none()
            && (told.is_some() || self.picked.open)
            && let Some(is) = &is
        {
            let now = self.stands_for(is);
            out.extend(self.show(now));
        }
        let held = std::mem::take(&mut self.held);
        let starts = self.turn_held.take();
        for (n, (text, images)) in held.into_iter().enumerate() {
            match &self.mode_blocked {
                Some(why) if starts == Some(n) => {
                    self.turn_active = false;
                    out.extend(not_run(why.clone()));
                }
                Some(_) => out.push(not_sent(&text)),
                None if starts == Some(n) => {
                    let sent = self.start_turn_with(&text, &images);
                    let begun = |o: &Out| matches!(o, Out::Event(HarnessEvent::TurnStarted));
                    out.extend(sent.into_iter().filter(|o| !begun(o)));
                }
                None => out.extend(self.steer_with(&text, &images)),
            }
        }
        out
    }

    /// A turn ends, and its cards with it. A subagent in the background works
    /// on after one that `ended_well`, and what it asked stays open.
    fn deny_open(&mut self, ended_well: bool) -> Vec<Out> {
        let goes_on = |id: &String| self.open_tools.get(id).is_some_and(Option::is_some);
        let is_over = |step: Option<&String>| !(ended_well && step.is_some_and(goes_on));
        let denied = self
            .pending
            .take_those(|open| is_over(open.tool_use_id.as_ref()));
        Self::denied(denied, "The turn ended before the user answered.")
    }

    fn denied(open: Vec<(String, PendingApproval)>, why: &str) -> Vec<Out> {
        let deny = json!({"behavior": "deny", "message": why});
        let each = open.into_iter().flat_map(|(native_id, open)| {
            let resolved = Out::Event(HarnessEvent::RequestResolved { native_id });
            [Self::answer(&open.request_id, &deny), resolved]
        });
        each.collect()
    }

    fn answer(request_id: &str, response: &Value) -> Out {
        Out::Send(json!({
            "type": "control_response",
            "response": {"subtype": "success", "request_id": request_id, "response": response}
        }))
    }

    pub fn respond(
        &mut self,
        request_id: &str,
        decision: DecisionKind,
        reply: Option<RequestReply>,
    ) -> Vec<Out> {
        let Some(pending) = self.pending.take(request_id) else {
            return vec![];
        };
        let reply = reply.unwrap_or_default();
        let response = match (pending.tool.as_str(), decision) {
            (_, DecisionKind::DenyAndStop) => {
                self.interrupt_requested = true;
                json!({"behavior": "deny", "message": "The user denied this action and stopped the turn.", "interrupt": true})
            }
            // Answers go back in the tool's input, keyed by question text.
            (QUESTION_TOOL, DecisionKind::AllowOnce | DecisionKind::AllowSession) => {
                let answers: serde_json::Map<String, Value> = reply
                    .answers
                    .iter()
                    .map(|a| (a.id.clone(), json!(a.answers.join(", "))))
                    .collect();
                let mut input = pending.input.clone();
                input["answers"] = Value::Object(answers);
                json!({"behavior": "allow", "updatedInput": input})
            }
            (QUESTION_TOOL, _) => json!({"behavior": "deny", "message": reply
                .message
                .unwrap_or_else(|| "The user chose not to answer. Carry on with your best judgement, or ask in plain text.".into())}),
            // Approving a plan leaves plan mode.
            (PLAN_TOOL, DecisionKind::AllowOnce | DecisionKind::AllowSession) => {
                let mode = if decision == DecisionKind::AllowSession {
                    "acceptEdits"
                } else {
                    "default"
                };
                json!({"behavior": "allow", "updatedInput": pending.input,
                       "updatedPermissions": [{"type": "setMode", "mode": mode, "destination": "session"}]})
            }
            (PLAN_TOOL, _) => {
                let message = match reply.message.as_deref().map(str::trim) {
                    Some(m) if !m.is_empty() => format!(
                        "The user wants changes to the plan before you start. Stay in plan mode, revise the plan, and present it again. Their feedback:\n\n{m}"
                    ),
                    _ => "The user didn't approve the plan. Stay in plan mode and ask what they'd like to change.".to_owned(),
                };
                json!({"behavior": "deny", "message": message})
            }
            (_, DecisionKind::AllowOnce) => {
                json!({"behavior": "allow", "updatedInput": pending.input})
            }
            (_, DecisionKind::AllowSession) => {
                let rules: Vec<Value> = session_rules(&pending.suggestions)
                    .map(|s| {
                        let mut s = s.clone();
                        s["destination"] = json!("session");
                        s
                    })
                    .collect();
                json!({"behavior": "allow", "updatedInput": pending.input, "updatedPermissions": rules})
            }
            (_, DecisionKind::Deny) => {
                json!({"behavior": "deny", "message": "The user denied this action."})
            }
        };
        // It leaves planning before we tell it where to.
        self.plan_approved |= pending.tool == PLAN_TOOL
            && matches!(
                decision,
                DecisionKind::AllowOnce | DecisionKind::AllowSession
            );
        if matches!(decision, DecisionKind::Deny | DecisionKind::DenyAndStop)
            && let Some(tool) = &pending.tool_use_id
        {
            self.denied_tools.insert(tool.clone());
        }
        let mut out = vec![
            Self::answer(&pending.request_id, &response),
            Out::Event(HarnessEvent::RequestResolved {
                native_id: request_id.to_owned(),
            }),
        ];
        // What waited to go into this turn.
        if decision == DecisionKind::DenyAndStop && self.turn_held.is_none() {
            out.extend(self.drop_held().1);
        }
        out
    }

    // -- incoming -----------------------------------------------------------

    pub fn on_line(&mut self, line: &str) -> Vec<Out> {
        match serde_json::from_str::<Value>(line) {
            Ok(v) => self.on_value(&v),
            Err(err) => {
                // Not the line itself: it can hold anything the agent read.
                tracing::warn!(%err, len = line.len(), "unparseable claude stdout line");
                vec![]
            }
        }
    }

    pub fn on_value(&mut self, v: &Value) -> Vec<Out> {
        if self.comes_back
            && let Some(lost) = lost_chat(v)
        {
            return vec![Out::Event(lost)];
        }
        if matches!(
            str_at(v, "type"),
            Some("stream_event" | "assistant" | "user" | "result")
        ) {
            self.awaiting_echo = false;
            self.comes_back = false;
        }
        // Claude answering with no turn open has started one itself: a
        // background task that finished as a turn ended comes back to it
        // as a message of Claude's own. A background subagent's steps carry
        // a parent and may come after the turn; they don't start one.
        let mut out = Vec::new();
        if !self.turn_active
            && matches!(str_at(v, "type"), Some("stream_event" | "assistant"))
            && str_at(v, "parent_tool_use_id").is_none()
        {
            self.turn_active = true;
            self.interrupt_requested = false;
            out.push(Out::Event(HarnessEvent::TurnStarted));
        }
        // Each step of the main conversation says what it sent: the whole
        // context. Subagents have contexts of their own.
        if str_at(v, "parent_tool_use_id").is_none() {
            let usage = match str_at(v, "type") {
                Some("stream_event") => v.pointer("/event/message/usage"),
                Some("assistant") => v.pointer("/message/usage"),
                _ => None,
            };
            if let Some(usage) = usage {
                let tokens = u64_at(usage, "input_tokens")
                    + u64_at(usage, "cache_read_input_tokens")
                    + u64_at(usage, "cache_creation_input_tokens");
                out.extend(self.context_now(Some(tokens), None));
            }
        }
        out.extend(self.dispatch(v));
        out
    }

    /// A `ContextUsed` when the context's size or window changed.
    fn context_now(&mut self, tokens: Option<u64>, window: Option<u64>) -> Option<Out> {
        let last = self.context.unwrap_or_default();
        let now = ContextUse {
            tokens: tokens.filter(|t| *t > 0).unwrap_or(last.tokens),
            window: window.or(last.window),
        };
        if now.tokens == 0 || Some(now) == self.context {
            return None;
        }
        self.context = Some(now);
        Some(Out::Event(HarnessEvent::ContextUsed(now)))
    }

    fn dispatch(&mut self, v: &Value) -> Vec<Out> {
        match str_at(v, "type") {
            Some("system") => self.on_system(v),
            Some("stream_event") => {
                self.replied = true;
                self.on_stream_event(v)
            }
            Some("assistant") => {
                self.replied = true;
                self.on_assistant(v)
            }
            Some("user") => self.on_user(v),
            Some("control_request") => self.on_control_request(v),
            // Claude no longer needs the answer to a request of its.
            Some("control_cancel_request") => {
                let id = str_at(v, "request_id").unwrap_or_default();
                let withdrawn = self.pending.withdraw(id);
                withdrawn
                    .map(|(native_id, _)| Out::Event(HarnessEvent::RequestResolved { native_id }))
                    .into_iter()
                    .collect()
            }
            Some("control_response") => self.on_control_response(v),
            Some("result") => self.on_result(v),
            Some("rate_limit_event") => {
                self.on_rate_limit(v.get("rate_limit_info").unwrap_or(&Value::Null));
                vec![]
            }
            // `--prompt-suggestions` (not passed by us; it can be added in
            // `[harness.claude] extra_args`): after a turn's result.
            Some("prompt_suggestion") => match str_at(v, "suggestion").map(str::trim) {
                Some(text) if !text.is_empty() => {
                    vec![Out::Event(HarnessEvent::PromptSuggestion(text.to_owned()))]
                }
                _ => vec![],
            },
            _ => vec![],
        }
    }

    /// Claude's word on a plan limit: used up (`rejected`, and no extra
    /// usage to fall back on), or fine again.
    fn on_rate_limit(&mut self, info: &Value) {
        let flag = |key: &str| info.get(key).and_then(Value::as_bool) == Some(true);
        let extra = matches!(
            str_at(info, "overageStatus"),
            Some("allowed" | "allowed_warning")
        ) || flag("isUsingOverage")
            || flag("overageInUse");
        let which = str_at(info, "rateLimitType")
            .unwrap_or("unknown")
            .to_owned();
        match str_at(info, "status") {
            Some("rejected") if !extra => {
                // Seconds since the epoch.
                let resets = info
                    .get("resetsAt")
                    .and_then(Value::as_i64)
                    .filter(|s| *s > 0)
                    .map(|s| s.saturating_mul(1000));
                self.limits_hit.insert(which, resets);
            }
            Some(_) => {
                self.limits_hit.remove(&which);
            }
            None => {}
        }
    }

    /// The limit that ended a failed turn, if one did: every limit that is
    /// used up has to reset before the turn can go on, so the latest reset
    /// counts (unknown if any of them is).
    fn limit_hit(&mut self, now_ms: i64) -> Option<loft_harness::LimitHit> {
        // One that has reset since was never taken back: forget it.
        self.limits_hit
            .retain(|_, resets| resets.is_none_or(|at| at > now_ms));
        let refused = std::mem::take(&mut self.refused_for_limit);
        if self.limits_hit.is_empty() {
            return refused.then(loft_harness::LimitHit::default);
        }
        let resets_at_ms = self
            .limits_hit
            .values()
            .copied()
            .collect::<Option<Vec<i64>>>()
            .and_then(|all| all.into_iter().max());
        Some(loft_harness::LimitHit { resets_at_ms })
    }

    fn on_system(&mut self, v: &Value) -> Vec<Out> {
        match str_at(v, "subtype") {
            Some("init") => {
                let key = str_at(v, "apiKeySource");
                self.has_key = key.is_some_and(|key| !matches!(key, "" | "none" | "oauth"));
                let mut out = self.mode_said(v);
                out.push(Out::Event(HarnessEvent::SessionReady {
                    models: vec![],
                    native_session_id: str_at(v, "session_id").unwrap_or_default().to_owned(),
                    model: str_at(v, "model").map(str::to_owned),
                    slash_commands: v
                        .get("slash_commands")
                        .and_then(Value::as_array)
                        .map(|a| {
                            a.iter()
                                .filter_map(|s| s.as_str().map(str::to_owned))
                                .collect()
                        })
                        .unwrap_or_default(),
                }));
                out
            }
            Some("status") if v.get("permissionMode").is_some() => self.mode_said(v),
            Some("task_started") => {
                let mut out = Vec::new();
                if let (Some(task), Some(tool)) = (str_at(v, "task_id"), str_at(v, "tool_use_id")) {
                    if self.agents.contains(tool) {
                        self.agent_tasks.insert(task.to_owned(), tool.to_owned());
                    }
                    match self.agent_tasks.get(task).cloned() {
                        // A subagent resumed by a message: its own item
                        // is in progress again, until its task ends anew.
                        Some(agent) if agent != tool => {
                            if self.agents.insert(agent.clone()) {
                                out.push(Out::Event(HarnessEvent::ItemReopened {
                                    native_id: agent.clone(),
                                }));
                            }
                            self.tasks.retain(|_, t| t != task);
                            self.tasks.insert(agent, task.to_owned());
                        }
                        _ => {
                            self.tasks.insert(tool.to_owned(), task.to_owned());
                        }
                    }
                }
                // A command a subagent runs and waits for is one of its
                // steps, not background work of its own.
                let flag = |key: &str| v.get(key).and_then(Value::as_bool) == Some(true);
                let step = flag("owned_by_subagent") && !flag("is_backgrounded");
                match str_at(v, "task_id") {
                    Some(_) if step => {}
                    Some(task) => {
                        let what = str_at(v, "description")
                            .or_else(|| str_at(v, "subagent_type"))
                            .unwrap_or("a background task")
                            .to_owned();
                        self.open_tasks.insert(task.to_owned(), what);
                        out.extend(self.background_tasks());
                    }
                    None => {}
                }
                out
            }
            // A task finished (or stopped, or failed).
            Some("task_notification") => match str_at(v, "task_id") {
                Some(task) => {
                    let mut out = self.task_ended(task, str_at(v, "status"));
                    if self.open_tasks.remove(task).is_some() {
                        out.extend(self.background_tasks());
                    }
                    out
                }
                None => vec![],
            },
            Some("api_retry") => vec![Out::Event(HarnessEvent::Notice {
                level: NoticeLevel::Warning,
                text: "Claude API error — retrying…".into(),
            })],
            // Claude is summarizing the conversation (`/compact`, or by
            // itself as the context fills up): say so while it does.
            Some("status") => match str_at(v, "status") {
                Some("compacting") if self.compacting.is_none() => {
                    let native_id = format!("compact:{}", str_at(v, "uuid").unwrap_or_default());
                    self.compacting = Some(native_id.clone());
                    vec![Out::Event(HarnessEvent::ItemStarted {
                        native_id,
                        body: ItemBody::Notice {
                            level: NoticeLevel::Info,
                            text: "Compacting the conversation…".into(),
                        },
                        parent: None,
                    })]
                }
                None if str_at(v, "compact_result") == Some("failed") => {
                    let text = match str_at(v, "compact_error") {
                        Some(why) => format!("Compacting failed: {why}"),
                        None => "Compacting failed.".into(),
                    };
                    self.compacted(NoticeLevel::Warning, text, ItemStatus::Failed)
                }
                // Done: the numbers follow (`compact_boundary`).
                _ => vec![],
            },
            // Compacted. The size Claude gives here for what is left counts
            // only the messages, not the prompt and tools that are always
            // there, so ask it how full the context really is now.
            Some("compact_boundary") => {
                let before = v
                    .pointer("/compact_metadata/pre_tokens")
                    .and_then(Value::as_u64);
                let id = self.next_request_id();
                self.compact_query = Some((id.clone(), before));
                vec![Out::Send(json!({
                    "type": "control_request", "request_id": id,
                    "request": {"subtype": "get_context_usage"}
                }))]
            }
            _ => vec![],
        }
    }

    /// What a scheduling tool of Claude's did (its structured result): jobs
    /// kept in this process would be lost with it.
    fn scheduled(&mut self, tool: &str, result: Option<&Value>) -> Vec<Out> {
        let had = !self.jobs.is_empty();
        let text = |key: &str| str_at(result?, key);
        let time = |key: &str| result?.get(key)?.as_i64();
        let flag =
            |key: &str| result.and_then(|r| r.get(key)).and_then(Value::as_bool) == Some(true);
        match tool {
            "CronDelete" => {
                if let Some(id) = text("id") {
                    self.jobs.remove(id);
                }
            }
            "ScheduleWakeup" if flag("stopped") => {
                self.jobs.remove(WAKEUP_JOB);
            }
            "ScheduleWakeup" => {
                self.jobs
                    .insert(WAKEUP_JOB.to_owned(), time("scheduledFor"));
            }
            _ => {
                let once = result.and_then(|r| r.get("recurring")) == Some(&Value::Bool(false));
                self.jobs.insert(
                    text("id").unwrap_or("job").to_owned(),
                    time("nextFireAt").filter(|_| once),
                );
            }
        }
        self.wakes(had)
    }

    /// Says so when Claude has jobs ahead of it, or none any more.
    fn wakes(&self, had: bool) -> Vec<Out> {
        let has = !self.jobs.is_empty();
        if has == had {
            return vec![];
        }
        vec![Out::Event(HarnessEvent::Holds(has))]
    }

    /// How a compaction went: in place of its "Compacting…" line when
    /// there is one, a notice of its own otherwise.
    fn compacted(&mut self, level: NoticeLevel, text: String, status: ItemStatus) -> Vec<Out> {
        vec![Out::Event(match self.compacting.take() {
            Some(native_id) => HarnessEvent::ItemCompleted {
                native_id,
                body: Some(ItemBody::Notice { level, text }),
                tool_result: None,
                status,
            },
            None => HarnessEvent::Notice { level, text },
        })]
    }

    /// A task ended. When it was a subagent launched in the background,
    /// this is where its item ends too (see `agents`), along with any step
    /// it still had open.
    fn task_ended(&mut self, task: &str, how: Option<&str>) -> Vec<Out> {
        let Some(tool) = self
            .tasks
            .iter()
            .find(|(_, t)| t.as_str() == task)
            .map(|(tool, _)| tool.clone())
        else {
            return vec![];
        };
        self.tasks.remove(&tool);
        // Still waiting for its result: run in the foreground, and the
        // result ends it.
        if self.open_tools.contains_key(&tool) || !self.agents.remove(&tool) {
            return vec![];
        }
        let status = match how {
            Some("completed") | None => ItemStatus::Completed,
            Some("stopped" | "killed") => ItemStatus::Declined,
            Some(_) => ItemStatus::Failed,
        };
        let steps: Vec<String> = self
            .open_tools
            .iter()
            .filter(|(_, parent)| parent.as_deref() == Some(tool.as_str()))
            .map(|(id, _)| id.clone())
            .collect();
        let asked = self.pending.take_those(|open| {
            let step = open.tool_use_id.as_ref();
            step.is_some_and(|step| steps.contains(step))
        });
        let mut out = Self::denied(asked, "The subagent ended before the user answered.");
        for step in steps {
            self.open_tools.remove(&step);
            self.agents.remove(&step);
            out.push(Out::Event(HarnessEvent::ItemCompleted {
                native_id: step,
                body: None,
                tool_result: None,
                status: match status {
                    ItemStatus::Completed => ItemStatus::Completed,
                    _ => ItemStatus::Failed,
                },
            }));
        }
        out.push(Out::Event(HarnessEvent::ItemCompleted {
            native_id: tool,
            body: None,
            tool_result: None,
            status,
        }));
        out
    }

    fn background_tasks(&self) -> Vec<Out> {
        vec![Out::Event(HarnessEvent::BackgroundTasks(
            self.open_tasks.values().cloned().collect(),
        ))]
    }

    fn on_stream_event(&mut self, v: &Value) -> Vec<Out> {
        let Some(event) = v.get("event") else {
            return vec![];
        };
        let msg_id = str_at(v, "api_message_id").unwrap_or_default().to_owned();
        let parent = str_at(v, "parent_tool_use_id").map(str::to_owned);
        let index = event.get("index").and_then(Value::as_u64).unwrap_or(0);
        match str_at(event, "type") {
            Some("content_block_start") => {
                let block = event.get("content_block").unwrap_or(&Value::Null);
                let (body, channel) = match str_at(block, "type") {
                    Some("text") => (
                        ItemBody::AssistantMessage {
                            text: String::new(),
                        },
                        DeltaChannel::Text,
                    ),
                    Some("thinking") => (
                        ItemBody::Reasoning {
                            text: String::new(),
                        },
                        DeltaChannel::Reasoning,
                    ),
                    // A view: its page shows up as the agent writes it.
                    Some("tool_use")
                        if str_at(block, "name").is_some_and(loft_view::is_tool)
                            && str_at(block, "id").is_some() =>
                    {
                        let id = str_at(block, "id").unwrap_or_default().to_owned();
                        let name = str_at(block, "name").unwrap_or_default().to_owned();
                        if self.open_tools.contains_key(&id) {
                            return vec![];
                        }
                        self.open_tools.insert(id.clone(), parent.clone());
                        self.view_calls.insert(
                            (msg_id, index),
                            ViewCall {
                                id: id.clone(),
                                json: String::new(),
                                sent: 0,
                            },
                        );
                        let input = serde_json::json!({ loft_view::PARTIAL: true });
                        return vec![Out::Event(HarnessEvent::ItemStarted {
                            native_id: id,
                            body: ItemBody::ToolCall {
                                title: tool_title(&name, &input),
                                tool_kind: tool_kind(&name),
                                tool: name,
                                input,
                                output: None,
                                is_error: false,
                                images: Vec::new(),
                            },
                            parent,
                        })];
                    }
                    _ => return vec![],
                };
                let native_id = format!("{msg_id}:{index}");
                self.streamed_messages.insert(msg_id.clone());
                self.open_blocks
                    .insert((msg_id, index), (native_id.clone(), channel));
                vec![Out::Event(HarnessEvent::ItemStarted {
                    native_id,
                    body,
                    parent,
                })]
            }
            Some("content_block_delta") => {
                let delta = event.get("delta").unwrap_or(&Value::Null);
                if let Some(call) = self.view_calls.get_mut(&(msg_id.clone(), index)) {
                    if str_at(delta, "type") != Some("input_json_delta") {
                        return vec![];
                    }
                    call.json
                        .push_str(str_at(delta, "partial_json").unwrap_or_default());
                    if call.json.len() < call.sent + VIEW_STEP {
                        return vec![];
                    }
                    call.sent = call.json.len();
                    let so_far = loft_view::partial(&call.json);
                    return vec![Out::Event(HarnessEvent::ToolInput {
                        native_id: call.id.clone(),
                        input: serde_json::json!({ "title": so_far.title, "html": so_far.html }),
                        partial: true,
                    })];
                }
                let Some((native_id, channel)) = self.open_blocks.get(&(msg_id, index)) else {
                    return vec![];
                };
                let text = match (str_at(delta, "type"), channel) {
                    (Some("text_delta"), DeltaChannel::Text) => str_at(delta, "text"),
                    (Some("thinking_delta"), DeltaChannel::Reasoning) => str_at(delta, "thinking"),
                    _ => None,
                };
                match text {
                    Some(t) if !t.is_empty() => vec![Out::Event(HarnessEvent::ItemDelta {
                        native_id: native_id.clone(),
                        channel: *channel,
                        text: t.to_owned(),
                    })],
                    _ => vec![],
                }
            }
            Some("content_block_stop")
                if self.view_calls.contains_key(&(msg_id.clone(), index)) =>
            {
                let Some(call) = self.view_calls.remove(&(msg_id, index)) else {
                    return vec![];
                };
                // Whole now: as the agent wrote it, or (should the JSON not
                // read) as much of it as did.
                let input = serde_json::from_str::<Value>(&call.json).unwrap_or_else(|_| {
                    let view = loft_view::partial(&call.json);
                    serde_json::json!({ "title": view.title, "html": view.html })
                });
                vec![Out::Event(HarnessEvent::ToolInput {
                    native_id: call.id,
                    input,
                    partial: false,
                })]
            }
            Some("content_block_stop") => match self.open_blocks.remove(&(msg_id, index)) {
                Some((native_id, _)) => vec![Out::Event(HarnessEvent::ItemCompleted {
                    native_id,
                    body: None,
                    tool_result: None,
                    status: ItemStatus::Completed,
                })],
                None => vec![],
            },
            _ => vec![],
        }
    }

    fn on_assistant(&mut self, v: &Value) -> Vec<Out> {
        let message = v.get("message").unwrap_or(&Value::Null);
        let msg_id = str_at(message, "id").unwrap_or_default().to_owned();
        let parent = str_at(v, "parent_tool_use_id").map(str::to_owned);
        let streamed = self.streamed_messages.contains(&msg_id);
        let mut out = Vec::new();
        // Claude Code's own message about a request that failed: kept for
        // the turn's error, not shown as the agent's reply.
        let failed_request = parent.is_none() && str_at(v, "error").is_some();
        if parent.is_none() {
            self.refused_for_limit = str_at(v, "error") == Some("rate_limit");
            self.refused_signed_out = str_at(v, "error") == Some("authentication_failed");
            if self.refused_for_limit {
                // What that refusal said about the limit, when it did.
                if let Some(info) = v.pointer("/api_error_params/rate_limit_info") {
                    self.on_rate_limit(info);
                }
            }
        }
        // The latest main-thread message marks where a fork can resume.
        if parent.is_none()
            && let Some(uuid) = str_at(v, "uuid")
        {
            out.push(Out::Event(HarnessEvent::TurnMarker {
                native_turn: uuid.to_owned(),
            }));
        }
        let Some(content) = message.get("content").and_then(Value::as_array) else {
            return out;
        };
        for (i, block) in content.iter().enumerate() {
            match str_at(block, "type") {
                Some("text") if failed_request => {
                    let text = str_at(block, "text").unwrap_or_default().trim();
                    if !text.is_empty() {
                        self.error_said = Some(text.to_owned());
                    }
                }
                Some("text") if !streamed => {
                    let native_id = format!("{msg_id}:{i}");
                    let text = str_at(block, "text").unwrap_or_default().to_owned();
                    out.push(Out::Event(HarnessEvent::ItemStarted {
                        parent: parent.clone(),
                        native_id: native_id.clone(),
                        body: ItemBody::AssistantMessage {
                            text: String::new(),
                        },
                    }));
                    out.push(Out::Event(HarnessEvent::ItemCompleted {
                        native_id,
                        body: Some(ItemBody::AssistantMessage { text }),
                        tool_result: None,
                        status: ItemStatus::Completed,
                    }));
                }
                Some("thinking") if !streamed => {
                    let native_id = format!("{msg_id}:{i}");
                    let text = str_at(block, "thinking").unwrap_or_default().to_owned();
                    out.push(Out::Event(HarnessEvent::ItemStarted {
                        parent: parent.clone(),
                        native_id: native_id.clone(),
                        body: ItemBody::Reasoning {
                            text: String::new(),
                        },
                    }));
                    out.push(Out::Event(HarnessEvent::ItemCompleted {
                        native_id,
                        body: Some(ItemBody::Reasoning { text }),
                        tool_result: None,
                        status: ItemStatus::Completed,
                    }));
                }
                Some("tool_use") => {
                    let Some(id) = str_at(block, "id") else {
                        continue;
                    };
                    if self.open_tools.contains_key(id) {
                        continue;
                    }
                    self.open_tools.insert(id.to_owned(), parent.clone());
                    let name = str_at(block, "name").unwrap_or("tool").to_owned();
                    if tool_kind(&name) == ToolKind::Subagent {
                        self.agents.insert(id.to_owned());
                    }
                    if SCHEDULING_TOOLS.contains(&name.as_str()) {
                        self.scheduling.insert(id.to_owned(), name.clone());
                    }
                    let input = block.get("input").cloned().unwrap_or(Value::Null);
                    out.push(Out::Event(HarnessEvent::ItemStarted {
                        parent: parent.clone(),
                        native_id: id.to_owned(),
                        body: ItemBody::ToolCall {
                            title: tool_title(&name, &input),
                            tool_kind: tool_kind(&name),
                            tool: name,
                            input,
                            output: None,
                            is_error: false,
                            images: Vec::new(),
                        },
                    }));
                }
                _ => {}
            }
        }
        out
    }

    fn on_user(&mut self, v: &Value) -> Vec<Out> {
        // Our own message echoed back: Claude has taken it in.
        if v.get("isReplay").and_then(Value::as_bool) == Some(true) {
            // Claude's own note about a command it ran for us ("Set model
            // to …" after `set_model`) comes back the same way. It is not
            // a message of ours and nothing answers it.
            if v.pointer("/message/content")
                .and_then(Value::as_str)
                .is_some_and(|text| {
                    let text = text.trim_start();
                    text.starts_with("<local-command-") || text.starts_with("<command-")
                })
            {
                return vec![];
            }
            self.echoes = true;
            let echoed = tool_result_text(v.pointer("/message/content"));
            let ours = self.take_echoed(&echoed);
            if ours && !self.turn_active {
                // A message sent mid-turn that Claude only got to after the
                // turn ended: it runs as a turn of its own.
                self.turn_active = true;
                self.interrupt_requested = false;
                return vec![Out::Event(HarnessEvent::TurnStarted)];
            }
            return vec![];
        }
        let Some(content) = v.pointer("/message/content").and_then(Value::as_array) else {
            // A plain-string user message is our own prompt echoed back.
            return vec![];
        };
        let mut out = Vec::new();
        for block in content {
            if str_at(block, "type") != Some("tool_result") {
                continue;
            }
            let Some(tool_id) = str_at(block, "tool_use_id") else {
                continue;
            };
            if self.open_tools.remove(tool_id).is_none() {
                continue;
            }
            let is_error = block
                .get("is_error")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let result = ToolResult {
                output: tool_result_text(block.get("content")),
                is_error,
                images: tool_result_images(block.get("content")),
            };
            if let Some(tool) = self.scheduling.remove(tool_id)
                && !is_error
            {
                out.extend(self.scheduled(&tool, v.get("tool_use_result")));
            }
            // A subagent launched in the background: this is its receipt,
            // and it works on until Claude says its task ended.
            let works_on = !is_error
                && self.agents.contains(tool_id)
                && self
                    .tasks
                    .get(tool_id)
                    .is_some_and(|task| self.open_tasks.contains_key(task));
            if works_on {
                out.push(Out::Event(HarnessEvent::ToolOutput {
                    native_id: tool_id.to_owned(),
                    result,
                }));
                continue;
            }
            self.agents.remove(tool_id);
            let status = if self.denied_tools.remove(tool_id) {
                ItemStatus::Declined
            } else if is_error {
                ItemStatus::Failed
            } else {
                ItemStatus::Completed
            };
            out.push(Out::Event(HarnessEvent::ItemCompleted {
                native_id: tool_id.to_owned(),
                body: None,
                tool_result: Some(result),
                status,
            }));
        }
        out
    }

    fn on_control_request(&mut self, v: &Value) -> Vec<Out> {
        let request_id = str_at(v, "request_id").unwrap_or_default().to_owned();
        let request = v.get("request").unwrap_or(&Value::Null);
        match str_at(request, "subtype") {
            Some("can_use_tool") => {
                let tool = str_at(request, "tool_name").unwrap_or("tool").to_owned();
                let input = request.get("input").cloned().unwrap_or(Value::Null);
                let named = str_at(request, "tool_name").is_some_and(|n| !n.trim().is_empty());
                if !named && says_nothing(&input) {
                    let deny = json!({"behavior": "deny", "message": "The request doesn't say what it is for."});
                    return vec![
                        Self::answer(&request_id, &deny),
                        Out::Event(HarnessEvent::Notice {
                            level: NoticeLevel::Warning,
                            text: "Claude asked for approval without saying for what, so it was refused"
                                .into(),
                        }),
                    ];
                }
                let display = str_at(request, "display_name").unwrap_or(&tool).to_owned();
                // What is asked for, not the agent's words about it; those
                // only when the input says nothing.
                let summary = match (tool_title(&tool, &input), str_at(request, "description")) {
                    (title, Some(words)) if title == tool => words.to_owned(),
                    (title, _) => title,
                };
                let tool_use_id = str_at(request, "tool_use_id").map(str::to_owned);
                let native_id = match self.pending.add(
                    &request_id,
                    PendingApproval {
                        request_id: request_id.clone(),
                        tool: tool.clone(),
                        input: input.clone(),
                        suggestions: request
                            .get("permission_suggestions")
                            .and_then(Value::as_array)
                            .cloned()
                            .unwrap_or_default(),
                        tool_use_id: tool_use_id.clone(),
                    },
                ) {
                    Ok(id) => id,
                    // Claude uses the id of one that is still open (this
                    // answers both), or has too many open.
                    Err(refused) => {
                        let deny = json!({"behavior": "deny", "message": "This request could not be shown to the user."});
                        let mut out = vec![Self::answer(&request_id, &deny)];
                        out.extend(refused.open.map(|(native_id, _)| {
                            Out::Event(HarnessEvent::RequestResolved { native_id })
                        }));
                        return out;
                    }
                };
                if tool == QUESTION_TOOL {
                    let questions = questions(&input);
                    let first = questions
                        .first()
                        .map(|q| q.question.clone())
                        .unwrap_or_default();
                    return vec![Out::Event(HarnessEvent::RequestOpened {
                        native_id,
                        kind: RequestKind::Question,
                        title: format!("{display}: {first}"),
                        detail: json!({ "questions": questions }),
                        options: vec![
                            DecisionKind::AllowOnce,
                            DecisionKind::Deny,
                            DecisionKind::DenyAndStop,
                        ],
                        related_item: tool_use_id,
                    })];
                }
                if tool == PLAN_TOOL {
                    let plan = str_at(&input, "plan").unwrap_or_default();
                    return vec![Out::Event(HarnessEvent::RequestOpened {
                        native_id,
                        kind: RequestKind::Plan,
                        title: format!("{display}: Plan"),
                        detail: json!({ "plan": plan }),
                        options: vec![
                            DecisionKind::AllowSession,
                            DecisionKind::AllowOnce,
                            DecisionKind::Deny,
                            DecisionKind::DenyAndStop,
                        ],
                        related_item: tool_use_id,
                    })];
                }
                let suggestions = request
                    .get("permission_suggestions")
                    .and_then(Value::as_array)
                    .map(Vec::as_slice)
                    .unwrap_or_default();
                let covers: Vec<String> = session_rules(suggestions)
                    .filter_map(|s| s.get("rules")?.as_array())
                    .flatten()
                    .map(|rule| {
                        let tool = str_at(rule, "toolName").unwrap_or("?");
                        rule_in_words(tool, str_at(rule, "ruleContent"))
                    })
                    .collect();
                let covers = (!covers.is_empty()).then(|| covers.join(", "));
                let kind = match tool_kind(&tool) {
                    ToolKind::FileChange => RequestKind::FileChangeApproval,
                    _ => RequestKind::ToolApproval,
                };
                vec![Out::Event(HarnessEvent::RequestOpened {
                    native_id,
                    kind,
                    title: format!("{display}: {summary}"),
                    detail: json!({
                        "tool": tool,
                        "input": input,
                        "blocked_path": request.get("blocked_path"),
                        "decision_reason": request.get("decision_reason"),
                        "covers": covers,
                    }),
                    options: vec![
                        DecisionKind::AllowOnce,
                        DecisionKind::AllowSession,
                        DecisionKind::Deny,
                        DecisionKind::DenyAndStop,
                    ],
                    related_item: tool_use_id,
                })]
            }
            other => {
                // Hooks / SDK MCP aren't registered by us; answer so the CLI
                // never blocks waiting.
                tracing::debug!(subtype = ?other, "unsupported claude control_request");
                vec![Out::Send(json!({
                    "type": "control_response",
                    "response": {"subtype": "error", "request_id": request_id,
                                 "error": format!("unsupported control request: {}", other.unwrap_or("?"))}
                }))]
            }
        }
    }

    fn on_control_response(&mut self, v: &Value) -> Vec<Out> {
        let id = v.pointer("/response/request_id").and_then(Value::as_str);
        if id.is_some() && id == self.cost_query.as_deref() {
            // Ours, and nobody is waiting for it: a CLI too old to answer
            // just leaves the first turn without a cost.
            self.cost_query = None;
            let plan = v.pointer("/response/response/subscription_type");
            self.says_no_plan = plan.is_some_and(|p| p.as_str().is_none_or(str::is_empty));
            if self.cost_before.is_none() && !self.replied {
                self.cost_before = dollars(v.pointer("/response/response/session/total_cost_usd"));
            }
            return vec![];
        }
        if id.is_some() && id == self.name_query.as_deref() {
            // A CLI too old to answer leaves the first line as the name.
            self.name_query = None;
            return v
                .pointer("/response/response/title")
                .and_then(Value::as_str)
                .filter(|title| !title.trim().is_empty())
                .map(|title| Out::Event(HarnessEvent::Title(title.to_owned())))
                .into_iter()
                .collect();
        }
        if let Some((_, before)) = self
            .compact_query
            .take_if(|(ours, _)| Some(ours.as_str()) == id)
        {
            // A CLI too old to answer leaves the numbers out.
            let answer = v.pointer("/response/response");
            let tokens = |key: &str| answer?.get(key)?.as_u64().filter(|n| *n > 0);
            let after = tokens("totalTokens");
            let mut out = Vec::new();
            if self.compacting.is_some() {
                let text = match (before, after) {
                    (Some(before), Some(after)) => format!(
                        "Conversation compacted: {} → {} tokens",
                        short_tokens(before),
                        short_tokens(after)
                    ),
                    _ => "Conversation compacted.".into(),
                };
                out.extend(self.compacted(NoticeLevel::Info, text, ItemStatus::Completed));
            }
            out.extend(self.context_now(after, tokens("maxTokens")));
            if let Some(result) = self.held_result.take() {
                out.extend(self.on_result(&result));
            }
            return out;
        }
        if let Some(id) = id
            && self.queries.remove(id)
        {
            let result = if v.pointer("/response/subtype").and_then(Value::as_str) == Some("error")
            {
                Err(v
                    .pointer("/response/error")
                    .and_then(Value::as_str)
                    .unwrap_or("Claude couldn't answer")
                    .to_owned())
            } else {
                Ok(v.pointer("/response/response")
                    .cloned()
                    .unwrap_or(Value::Null))
            };
            return vec![Out::Reply {
                request_id: id.to_owned(),
                result,
            }];
        }
        if let Some(at) = self
            .mode_queries
            .iter()
            .position(|(ours, _)| Some(ours.as_str()) == id)
        {
            let (_, mode) = self.mode_queries.remove(at);
            let why = v.pointer("/response/error").and_then(Value::as_str);
            if why.is_none() {
                let is = v.pointer("/response/response/mode");
                let is = is.and_then(Value::as_str).filter(|m| fits(m));
                self.mode_now = Some(is.map_or(mode, str::to_owned));
            }
            return self.on_mode(why);
        }
        let mut out = Vec::new();
        if id.is_some() && id == self.init_query.as_deref() {
            self.init_query = None;
            // One too old to say it took what it was started with.
            let has = v.pointer("/response/response/current_permission_mode");
            let has = has.and_then(Value::as_str).filter(|m| fits(m));
            self.mode_now = has.map(str::to_owned).or_else(|| self.began_in.clone());
            out = self.on_mode(None);
            if let Some(pay) = crate::pay::read(v, self.given) {
                out.push(Out::Event(HarnessEvent::Pays(pay)));
            }
        }
        if v.pointer("/response/response/commands").is_some() {
            let commands = commands(v);
            if !commands.is_empty() {
                out.push(Out::Event(HarnessEvent::CommandsAvailable(commands)));
            }
        }
        if v.pointer("/response/subtype").and_then(Value::as_str) == Some("error") {
            let msg = v
                .pointer("/response/error")
                .and_then(Value::as_str)
                .unwrap_or("control request failed");
            out.push(warning(format!("Claude: {msg}")));
        }
        out
    }

    /// Drops the messages an echo stands for; whether there were any. After
    /// a stop, Claude takes the messages queued behind it in as one,
    /// joined by newlines, and echoes that once.
    ///
    /// Claude takes messages in the order they were sent, so an echo of one
    /// means those sent before it are in too: they go with it. A missed
    /// echo then can't leave every later echo matched one message behind.
    fn take_echoed(&mut self, echoed: &str) -> bool {
        if self.unechoed.is_empty() {
            return false;
        }
        let echoed = echoed.trim();
        let text_at = |i: usize| self.unechoed[i].1.trim();
        // Where the echo starts: the message it is, else the first it begins
        // with (an image's echo can carry a note after the text), else the
        // oldest.
        let start = (0..self.unechoed.len())
            .find(|&i| text_at(i) == echoed)
            .or_else(|| {
                (0..self.unechoed.len())
                    .find(|&i| !text_at(i).is_empty() && echoed.starts_with(text_at(i)))
            })
            .unwrap_or(0);
        let mut joined = String::new();
        let mut covered = 1;
        for (i, (_, text)) in self.unechoed.iter().enumerate().skip(start) {
            if i > start {
                joined.push('\n');
            }
            joined.push_str(text.trim());
            if joined == echoed {
                covered = i - start + 1;
                break;
            }
            if !echoed.starts_with(&joined) {
                break;
            }
        }
        self.unechoed.drain(..start + covered);
        true
    }

    fn on_result(&mut self, v: &Value) -> Vec<Out> {
        if self.compact_query.is_some() && self.held_result.is_none() {
            self.held_result = Some(v.clone());
            return vec![];
        }
        let mut out = Vec::new();
        // The model's context window, from its usage so far (the largest:
        // a smaller model may have run a subagent).
        let window = v
            .get("modelUsage")
            .and_then(Value::as_object)
            .and_then(|m| {
                m.values()
                    .filter_map(|u| u.get("contextWindow")?.as_u64())
                    .max()
            });
        out.extend(self.context_now(None, window));
        // A message sent mid-turn that Claude hasn't taken in yet: it goes
        // on with it straight away, so this turn goes on too.
        let goes_on = self.echoes
            && !self.interrupt_requested
            && self.unechoed.iter().any(|(steer, _)| *steer);
        if !self.echoes {
            self.unechoed.clear();
        }
        // Anything still open is finished now.
        if self.compacting.is_some() {
            let text = match self.interrupt_requested {
                true => "Compacting stopped.",
                false => "Conversation compacted.",
            };
            out.extend(self.compacted(NoticeLevel::Info, text.into(), ItemStatus::Completed));
        }
        for ((_, _), (native_id, _)) in self.open_blocks.drain() {
            out.push(Out::Event(HarnessEvent::ItemCompleted {
                native_id,
                body: None,
                tool_result: None,
                status: ItemStatus::Completed,
            }));
        }
        // A subagent's steps outlive the turn when it runs in the background;
        // they stay open (and get their results later) unless the user
        // stopped the turn.
        let interrupted = self.interrupt_requested;
        let ended: Vec<String> = self
            .open_tools
            .iter()
            .filter(|(_, parent)| parent.is_none() || interrupted)
            .map(|(id, _)| id.clone())
            .collect();
        for tool in ended {
            self.open_tools.remove(&tool);
            self.agents.remove(&tool);
            out.push(Out::Event(HarnessEvent::ItemCompleted {
                native_id: tool,
                body: None,
                tool_result: None,
                status: ItemStatus::Failed,
            }));
        }
        let is_error = v.get("is_error").and_then(Value::as_bool).unwrap_or(false);
        let subtype = str_at(v, "subtype").unwrap_or("success");
        let status = if self.interrupt_requested {
            TurnStatus::Interrupted
        } else if subtype == "success" && !is_error {
            TurnStatus::Completed
        } else {
            TurnStatus::Failed
        };
        if !goes_on {
            out.extend(self.deny_open(status == TurnStatus::Completed));
        }
        let said = self.error_said.take();
        let error = (status == TurnStatus::Failed).then(|| {
            str_at(v, "result")
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .or(said)
                .unwrap_or_else(|| match subtype {
                    "error_max_turns" => loft_harness::TURN_LIMIT.to_owned(),
                    other => other.to_owned(),
                })
        });
        // Tokens and time are this result's own; the cost is the session's.
        let used = v.get("usage").and_then(Counts::claude).map(|counts| Used {
            counts,
            models: v
                .get("model_usage_since_last_result")
                .and_then(claude_models)
                .map(|(_, models)| models)
                .unwrap_or_default(),
            duration_ms: v.get("duration_ms").and_then(Value::as_u64),
        });
        self.streamed_messages.clear();
        self.denied_tools.clear();
        let before = self.carried.clone();
        let used = both(self.carried.take(), used);
        if goes_on {
            self.carried = used;
            self.awaiting_echo = true;
            self.parked_result = Some((v.clone(), before));
            return out;
        }
        self.parked_result = None;
        let mut usage = used.map(Used::usage);
        if let Some(usage) = usage.as_mut() {
            self.add_whole(usage, v);
        }
        let cost = self.cost_since(v);
        if let Some(usage) = usage.as_mut() {
            usage.cost_usd = cost;
        }
        // A turn of Claude's own ended; ours hasn't gone out.
        if self.turn_held.is_some() {
            return out;
        }
        self.turn_active = false;
        self.interrupt_requested = false;
        // Jobs that were to run once and have.
        let had = !self.jobs.is_empty();
        self.jobs.retain(|_, at| at.is_none_or(|at| at > now_ms()));
        out.extend(self.wakes(had));
        let limit = self.limit_hit(now_ms());
        if status == TurnStatus::Failed
            && let Some(limit) = limit
        {
            out.push(Out::Event(HarnessEvent::LimitReached(limit)));
        }
        if std::mem::take(&mut self.refused_signed_out) && status == TurnStatus::Failed {
            out.push(Out::Event(HarnessEvent::SignedOut));
        }
        out.push(Out::Event(HarnessEvent::TurnCompleted {
            status,
            usage,
            error,
        }));
        out
    }
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// Claude's tool for asking the user multiple-choice questions.
pub const QUESTION_TOOL: &str = "AskUserQuestion";
/// Claude's tool for presenting a plan and leaving plan mode.
pub const PLAN_TOOL: &str = "ExitPlanMode";

/// `AskUserQuestion`'s questions in canonical form: keyed by their text
/// (Claude's answers are), with a typed answer always allowed.
pub fn questions(input: &Value) -> Vec<Question> {
    input
        .get("questions")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|q| {
            let question = str_at(q, "question")?.to_owned();
            Some(Question {
                id: question.clone(),
                header: str_at(q, "header").unwrap_or_default().to_owned(),
                question,
                options: q
                    .get("options")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .filter_map(|o| {
                        Some(QuestionOption {
                            label: str_at(o, "label")?.to_owned(),
                            description: str_at(o, "description").unwrap_or_default().to_owned(),
                        })
                    })
                    .collect(),
                multi_select: q
                    .get("multiSelect")
                    .and_then(Value::as_bool)
                    .unwrap_or(false),
                allow_other: true,
                secret: false,
            })
        })
        .collect()
}

/// What one result says its part of a turn used.
#[derive(Debug, Clone)]
struct Used {
    counts: Counts,
    models: Vec<ModelTokens>,
    duration_ms: Option<u64>,
}

impl Used {
    fn usage(self) -> Usage {
        Usage {
            duration_ms: self.duration_ms,
            ..self.counts.usage(self.models)
        }
    }
}

/// Two parts of one turn, added up.
fn both(first: Option<Used>, then: Option<Used>) -> Option<Used> {
    let (Some(mut all), Some(then)) = (first.clone(), then.clone()) else {
        return first.or(then);
    };
    all.counts.add(&then.counts);
    add_models(&mut all.models, then.models);
    all.duration_ms = match (all.duration_ms, then.duration_ms) {
        (Some(a), Some(b)) => Some(a.saturating_add(b)),
        (a, b) => a.or(b),
    };
    Some(all)
}

/// What Claude Code is told for the mode `picked`: that one's own id, else
/// its name for the level, or for one that allows less if it is known to have
/// no such mode. `None`: nothing.
pub fn start_mode(picked: &Picked, modes: &[ModeInfo]) -> Option<String> {
    if let Some(id) = picked.id.as_ref().filter(|_| !picked.open) {
        return Some(id.clone());
    }
    let level = picked.level.filter(|_| !picked.open);
    let id = |mode: Option<&ModeInfo>| mode.and_then(|m| m.id.clone());
    match level {
        // What it was in before, until it says what it has.
        _ if picked.open && modes.is_empty() && picked.id.is_some() => picked.id.clone(),
        _ if picked.open && !modes.is_empty() => id(unpicked(modes)),
        _ if picked.open => Some(permission_mode_arg(PermissionMode::Auto).into()),
        // It says no by itself to one it doesn't have.
        Some(level) => {
            id(fitting(modes, level)).or_else(|| Some(permission_mode_arg(level).into()))
        }
        None => None,
    }
}

fn warning(text: String) -> Out {
    Out::Event(HarnessEvent::Notice {
        level: NoticeLevel::Warning,
        text,
    })
}

fn not_sent(text: &str) -> Out {
    warning(format!("Not sent: {text}"))
}

/// The turn fails because Claude isn't in the picked mode.
fn not_run(why: String) -> [Out; 2] {
    [
        Out::Event(HarnessEvent::NeedsMode),
        Out::Event(HarnessEvent::TurnCompleted {
            status: TurnStatus::Failed,
            usage: None,
            error: Some(why),
        }),
    ]
}

/// Claude Code has two names for the mode that asks.
fn same_mode(a: &str, b: &str) -> bool {
    let one = |m| if m == "default" { "manual" } else { m };
    one(a) == one(b)
}

/// The modes in `claude --help`: `--permission-mode <mode>  … (choices:
/// "acceptEdits", "auto", …)`.
pub fn modes(help: &str) -> Vec<loft_protocol::ModeInfo> {
    let choices = || {
        let (_, option) = help.split_once("--permission-mode <")?;
        // Its own text, up to the next option.
        let option = option.split("\n  -").next()?;
        let (_, choices) = option.split_once("(choices:")?;
        Some(choices.split_once(')')?.0)
    };
    let ids = choices().unwrap_or_default().split('"').skip(1).step_by(2);
    loft_harness::modes::tidy(ids.map(|id| loft_protocol::ModeInfo {
        level: loft_harness::modes::level(id),
        id: Some(id.to_owned()),
        ..Default::default()
    }))
}

fn permission_mode_arg(mode: PermissionMode) -> &'static str {
    match mode {
        PermissionMode::ReadOnly => "plan",
        PermissionMode::AskAll => "default",
        PermissionMode::AcceptEdits => "acceptEdits",
        PermissionMode::Auto => "auto",
        PermissionMode::FullAccess => "bypassPermissions",
    }
}

pub fn tool_kind(name: &str) -> ToolKind {
    match name {
        "Bash" | "BashOutput" | "KillShell" | "KillBash" => ToolKind::Command,
        "Edit" | "MultiEdit" | "Write" | "NotebookEdit" => ToolKind::FileChange,
        "Read" | "NotebookRead" | "LS" => ToolKind::FileRead,
        "Grep" | "Glob" | "WebSearch" | "ToolSearch" => ToolKind::Search,
        "WebFetch" => ToolKind::WebFetch,
        "Task" | "Agent" => ToolKind::Subagent,
        "TodoWrite" => ToolKind::Todo,
        n if n.starts_with("mcp__") => ToolKind::Mcp,
        _ => ToolKind::Other,
    }
}

/// One-line human detail for a tool call (the command, path, pattern…).
/// The tool name itself is shown separately by the UI.
pub fn tool_title(name: &str, input: &Value) -> String {
    let pick = |keys: &[&str]| {
        keys.iter()
            .find_map(|k| str_at(input, k).map(str::to_owned))
    };
    let detail = match tool_kind(name) {
        ToolKind::Command => pick(&["command"]),
        ToolKind::FileChange | ToolKind::FileRead => pick(&["file_path", "notebook_path", "path"]),
        ToolKind::Search => pick(&["pattern", "query"]),
        ToolKind::WebFetch => pick(&["url"]),
        ToolKind::Subagent => pick(&["description", "prompt"]),
        _ => None,
    };
    match detail {
        Some(d) => truncate(&d.replace('\n', " "), 200),
        None => name.to_owned(),
    }
}

fn tool_result_text(content: Option<&Value>) -> String {
    match content {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Array(parts)) => parts
            .iter()
            .filter_map(|p| str_at(p, "text"))
            .collect::<Vec<_>>()
            .join("\n"),
        Some(other) => other.to_string(),
        None => String::new(),
    }
}

/// The pictures in a tool result (an image file Read, an MCP screenshot).
fn tool_result_images(content: Option<&Value>) -> Vec<loft_harness::ToolImage> {
    content
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(loft_harness::ToolImage::from_block)
        .collect()
}

/// The rules of Claude's suggestions that a yes for the session adds.
fn session_rules(suggestions: &[Value]) -> impl Iterator<Item = &Value> {
    suggestions
        .iter()
        .filter(|s| str_at(s, "type") == Some("addRules") && str_at(s, "behavior") == Some("allow"))
}

/// What a rule lets the agent do. One that isn't known here stands as in Claude Code's own settings, `Bash(npm * test)`.
fn rule_in_words(tool: &str, only: Option<&str>) -> String {
    let Some(only) = only else {
        return format!("every use of {tool}");
    };
    let begins = only.strip_suffix(":*").or(only.strip_suffix(" *"));
    let is_plain = |words: &str| !words.trim().is_empty() && !words.contains(['*', '\\']);
    match (tool, begins) {
        ("Bash", Some(begins)) if is_plain(begins) => {
            format!("every command that starts with “{begins}”")
        }
        ("Bash", None) if is_plain(only) => format!("the command “{only}”"),
        _ => format!("{tool}({only})"),
    }
}

/// What Claude Code says, and nothing after it, when it finds no conversation
/// to resume (2.1.358; an older one gives no reason but the words).
fn lost_chat(v: &Value) -> Option<HarnessEvent> {
    const GONE: &str = "No conversation found";
    if str_at(v, "type") != Some("result") {
        return None;
    }
    let errors = v.get("errors").and_then(Value::as_array);
    let mut errors = errors.into_iter().flatten().filter_map(Value::as_str);
    let is_lost = str_at(v, "startup_failure_reason") == Some("resume_target_not_found")
        || errors.any(|error| error.starts_with(GONE));
    is_lost.then(|| loft_harness::lost_chat(GONE))
}

fn str_at<'a>(v: &'a Value, key: &str) -> Option<&'a str> {
    v.get(key).and_then(Value::as_str)
}

/// "152K", "6.7K", "1.2M".
fn short_tokens(n: u64) -> String {
    match n {
        n if n >= 1_000_000 => format!("{:.1}M", n as f64 / 1e6),
        n if n >= 10_000 => format!("{}K", n / 1_000),
        n if n >= 1_000 => format!("{:.1}K", n as f64 / 1e3),
        n => n.to_string(),
    }
}

fn u64_at(v: &Value, key: &str) -> u64 {
    v.get(key).and_then(Value::as_u64).unwrap_or(0)
}

fn truncate(s: &str, max: usize) -> String {
    if s.len() <= max {
        return s.to_owned();
    }
    let mut end = max;
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}…", &s[..end])
}

/// The slash commands in an `initialize` response.
pub fn commands(v: &Value) -> Vec<loft_protocol::SlashCommandInfo> {
    v.pointer("/response/response/commands")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|c| {
            let name = str_at(c, "name")?.to_owned();
            Some(loft_protocol::SlashCommandInfo {
                name,
                description: str_at(c, "description").unwrap_or_default().to_owned(),
                argument_hint: str_at(c, "argumentHint").unwrap_or_default().to_owned(),
                builtin: c.get("builtin").and_then(Value::as_bool).unwrap_or(false),
                insert: String::new(),
            })
        })
        .collect()
}

/// The model catalog in an `initialize` control response. Claude's
/// `default` row only names the recommended model; it marks that model as
/// the default instead of being listed itself.
pub fn models(response: &Value) -> Vec<loft_protocol::ModelInfo> {
    let rows: Vec<&Value> = response
        .pointer("/response/response/models")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|m| !m["disabled"].as_bool().unwrap_or(false))
        .collect();
    let default_model = rows
        .iter()
        .find(|m| m["value"] == "default")
        .and_then(|m| m["resolvedModel"].as_str());
    let mut default_marked = false;
    rows.iter()
        .filter(|m| m["value"] != "default")
        .filter_map(|m| {
            let id = m["value"].as_str()?;
            let resolved = m["resolvedModel"].as_str();
            let is_default =
                !default_marked && default_model.is_some() && resolved == default_model;
            default_marked |= is_default;
            Some(loft_protocol::ModelInfo {
                id: id.to_owned(),
                display_name: m["displayName"].as_str().unwrap_or(id).to_owned(),
                description: m["description"].as_str().map(str::to_owned),
                is_default,
                resolved_id: resolved.filter(|r| *r != id).map(str::to_owned),
                efforts: m["supportedEffortLevels"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|e| e.as_str().map(str::to_owned))
                    .collect(),
                ..Default::default()
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use loft_protocol::Tokens;

    /// Recorded of 2.1.358 with `--resume`, which ends right after it.
    #[test]
    fn a_rule_is_said_in_words() {
        for (tool, only, words) in [
            (
                "Bash",
                Some("echo bread *"),
                "every command that starts with “echo bread”",
            ),
            (
                "Bash",
                Some("npm test:*"),
                "every command that starts with “npm test”",
            ),
            ("Bash", Some("npm test"), "the command “npm test”"),
            // Not in words that would say less than it is.
            ("Bash", Some("npm * test"), "Bash(npm * test)"),
            ("Bash", Some("git * main *"), "Bash(git * main *)"),
            ("Bash", Some("*"), "Bash(*)"),
            ("Bash", Some(":*"), "Bash(:*)"),
            ("Read", Some("//tmp/**"), "Read(//tmp/**)"),
            ("Bash", None, "every use of Bash"),
        ] {
            assert_eq!(rule_in_words(tool, only), words);
        }
    }

    #[test]
    fn a_conversation_it_does_not_find_is_lost() {
        let mut t = Translator {
            comes_back: true,
            ..Default::default()
        };
        let mut line = json!({"type": "result", "subtype": "error_during_execution",
            "is_error": true, "num_turns": 0,
            "errors": ["No conversation found with session ID: 0b1e"],
            "startup_failure_reason": "resume_target_not_found"});
        for _ in 0..2 {
            let out = t.on_value(&line);
            let [Out::Event(HarnessEvent::LostChat { why, is_gone: true })] = &out[..] else {
                panic!("{out:?}")
            };
            assert_eq!(why, "doesn't have this chat any more");
            // An older one gives no reason.
            line.as_object_mut()
                .unwrap()
                .remove("startup_failure_reason");
        }
        let is_lost = |out: &Out| matches!(out, Out::Event(HarnessEvent::LostChat { .. }));
        let gone = line.clone();
        line["errors"] = json!(["Something else"]);
        // Nor does one that goes on with it lose it on the way.
        for line in [line, gone] {
            let out = t.on_value(&line);
            assert!(!out.iter().any(is_lost), "{line}");
        }
    }

    #[test]
    fn modes_come_from_the_help() {
        // As `claude --help` (2.1.358) prints it.
        let help = r#"
  -p, --print                           Print response and exit
  --permission-mode <mode>              Permission mode to use for the session
                                        (choices: "acceptEdits", "auto",
                                        "bypassPermissions", "manual",
                                        "dontAsk", "plan")
  --output-format <format>              Output format (choices: "text", "json")
"#;
        let list: Vec<_> = modes(help)
            .into_iter()
            .map(|m| (m.id.unwrap(), m.name, m.level))
            .collect();
        let want = |id: &str, name: &str, level| (id.to_owned(), name.to_owned(), level);
        assert_eq!(
            list,
            [
                want(
                    "acceptEdits",
                    "Accept edits",
                    Some(PermissionMode::AcceptEdits)
                ),
                want("auto", "Auto", Some(PermissionMode::Auto)),
                want(
                    "bypassPermissions",
                    "Bypass permissions",
                    Some(PermissionMode::FullAccess)
                ),
                want("manual", "Manual", Some(PermissionMode::AskAll)),
                want("dontAsk", "Dont ask", None),
                want("plan", "Plan", Some(PermissionMode::ReadOnly)),
            ]
        );
        // Never the choices of another option.
        let without = help.replace("(choices: \"acceptEdits\", \"auto\",", "(one of");
        for help in [
            "",
            "--permission-mode <",
            "--permission-mode <mode> (choices:",
            &without,
        ] {
            assert!(modes(help).is_empty(), "{help}");
        }
    }

    fn modes_of(ids: &[&str]) -> Vec<ModeInfo> {
        let mode = |id: &&str| ModeInfo {
            id: Some((*id).into()),
            level: loft_harness::modes::level(id),
            ..Default::default()
        };
        loft_harness::modes::tidy(ids.iter().map(mode))
    }

    fn pick(level: Option<PermissionMode>, id: Option<&str>) -> Picked {
        Picked {
            level,
            id: id.map(str::to_owned),
            open: false,
            unsure: false,
        }
    }

    fn open() -> Picked {
        Picked {
            level: Some(PermissionMode::Auto),
            id: None,
            open: true,
            unsure: false,
        }
    }

    /// A Claude that was asked for `picked`, and our question to it.
    fn started(picked: Picked, modes: &[&str]) -> (Translator, Value) {
        let mut t = Translator::new();
        t.starts_in(picked, modes_of(modes));
        let id = t.initialize()["request_id"].clone();
        (t, id)
    }

    fn answered(id: &Value, response: Value) -> Value {
        json!({"type": "control_response", "response": {"subtype": "success", "request_id": id,
            "response": response}})
    }

    fn prompts(out: &[Out]) -> Vec<&str> {
        out.iter()
            .filter_map(|o| match o {
                Out::Send(v) if v["type"] == "user" => v["message"]["content"].as_str(),
                _ => None,
            })
            .collect()
    }

    /// Why a turn failed for its mode.
    fn failed(out: &[Out]) -> Option<&str> {
        out.windows(2).find_map(|two| match two {
            [
                Out::Event(HarnessEvent::NeedsMode),
                Out::Event(HarnessEvent::TurnCompleted {
                    status: TurnStatus::Failed,
                    error: Some(why),
                    ..
                }),
            ] => Some(why.as_str()),
            _ => None,
        })
    }

    fn in_mode(out: &[Out]) -> Option<(Option<PermissionMode>, Option<&str>)> {
        out.iter().find_map(|o| match o {
            Out::Event(HarnessEvent::InMode { now, .. }) => Some((now.level, now.id.as_deref())),
            _ => None,
        })
    }

    const NEW: &[&str] = &[
        "acceptEdits",
        "auto",
        "bypassPermissions",
        "manual",
        "dontAsk",
        "plan",
    ];
    const OLD: &[&str] = &["acceptEdits", "bypassPermissions", "default", "plan"];

    /// The first message waits until Claude says which mode it is in, and
    /// goes only if that allows no more than the picked one.
    #[test]
    fn the_first_message_waits_for_the_mode() {
        use PermissionMode::*;
        for (picked, modes, told, has, runs, said) in [
            (
                pick(Some(Auto), None),
                NEW,
                Some("auto"),
                "auto",
                true,
                None,
            ),
            (
                pick(Some(AskAll), None),
                NEW,
                Some("manual"),
                "default",
                true,
                None,
            ),
            (
                pick(Some(AskAll), None),
                &[],
                Some("default"),
                "manual",
                true,
                None,
            ),
            (
                pick(Some(Auto), Some("auto")),
                NEW,
                Some("auto"),
                "manual",
                true,
                Some((AskAll, "manual")),
            ),
            // The one that was picked is the least it may be.
            (
                pick(Some(ReadOnly), None),
                NEW,
                Some("plan"),
                "acceptEdits",
                false,
                None,
            ),
            (
                pick(Some(ReadOnly), Some("dontAsk")),
                NEW,
                Some("dontAsk"),
                "default",
                false,
                None,
            ),
            (
                pick(Some(ReadOnly), Some("dontAsk")),
                NEW,
                Some("dontAsk"),
                "dontAsk",
                true,
                None,
            ),
            (
                pick(Some(AskAll), None),
                NEW,
                Some("manual"),
                "new",
                false,
                None,
            ),
            // One too old for its automatic mode.
            (
                pick(Some(Auto), None),
                OLD,
                Some("acceptEdits"),
                "acceptEdits",
                true,
                Some((AcceptEdits, "acceptEdits")),
            ),
            (
                open(),
                OLD,
                Some("acceptEdits"),
                "acceptEdits",
                true,
                Some((AcceptEdits, "acceptEdits")),
            ),
            (
                open(),
                NEW,
                Some("auto"),
                "default",
                true,
                Some((AskAll, "manual")),
            ),
            (open(), NEW, Some("auto"), "auto", true, None),
            (open(), &[], Some("auto"), "auto", true, None),
            (
                open(),
                &["default", "plan"],
                None,
                "default",
                true,
                Some((AskAll, "default")),
            ),
            (Picked::default(), NEW, None, "plan", true, None),
        ] {
            let case = format!("{picked:?} {has}");
            let (mut t, id) = started(picked, modes);
            assert_eq!(t.told.as_deref(), told, "{case}");
            let out = t.start_turn("go");
            let waits = told.is_some() || t.picked.open;
            assert_eq!(prompts(&out).is_empty(), waits, "{case}");
            let begun = |o: &Out| matches!(o, Out::Event(HarnessEvent::TurnStarted));
            assert!(out.iter().any(begun), "{case}");
            t.steer_with("and", &[]);
            let commands = json!([{"name": "compact", "description": ""}]);
            let out = t.on_value(&answered(
                &id,
                json!({"commands": commands, "current_permission_mode": has}),
            ));
            if waits {
                assert_eq!(
                    prompts(&out),
                    if runs { &["go", "and"][..] } else { &[] },
                    "{case}"
                );
                assert!(!out.iter().any(begun), "{case}: once");
            }
            assert_eq!(failed(&out).is_none(), runs, "{case}");
            assert_eq!(
                in_mode(&out),
                said.map(|(l, id)| (Some(l), Some(id))),
                "{case}"
            );
            let listed = |o: &Out| matches!(o, Out::Event(HarnessEvent::CommandsAvailable(_)));
            assert!(out.iter().any(listed), "{case}");
            // The same with the next one.
            if !runs {
                let out = t.start_turn("go on");
                assert!(prompts(&out).is_empty() && failed(&out).is_some(), "{case}");
                t.set_mode(None, None);
                assert!(t.mode_blocked.is_none());
            }
        }
        // One that doesn't say, or says no to the question.
        for answer in [
            answered(&json!("loft_1"), json!({"commands": []})),
            json!({"type": "control_response",
                "response": {"subtype": "error", "request_id": "loft_1", "error": "what?"}}),
        ] {
            let (mut t, _) = started(pick(Some(ReadOnly), None), NEW);
            t.start_turn("go");
            assert_eq!(prompts(&t.on_value(&answer)), ["go"]);
        }
        // Stopped while it waits: nothing goes, then or later.
        let (mut t, id) = started(pick(Some(ReadOnly), None), NEW);
        t.start_turn("go");
        let out = t.interrupt();
        assert!(matches!(
            &out[..],
            [
                Out::Event(HarnessEvent::Unsent),
                Out::Event(HarnessEvent::TurnCompleted {
                    status: TurnStatus::Interrupted,
                    ..
                })
            ]
        ));
        let out = t.on_value(&answered(&id, json!({"current_permission_mode": "plan"})));
        assert!(out.is_empty(), "{out:?}");
    }

    /// The refusal names the mode it is in and how to go on.
    #[test]
    fn a_message_that_waits_for_the_mode_is_never_lost_silently() {
        let not = |out: &[Out]| -> Vec<String> {
            out.iter()
                .filter_map(|o| match o {
                    Out::Event(HarnessEvent::Notice { text, .. }) => Some(text.clone()),
                    _ => None,
                })
                .collect()
        };
        // Stopped: what was written behind the first is named.
        let (mut t, id) = started(pick(Some(PermissionMode::ReadOnly), None), NEW);
        t.start_turn("go");
        t.steer_with("and this", &[]);
        let out = t.interrupt();
        assert_eq!(not(&out), ["Not sent: and this"]);
        assert!(
            t.on_value(&answered(&id, json!({"current_permission_mode": "plan"})))
                .is_empty()
        );
        assert_eq!(prompts(&t.start_turn("again")), ["again"]);

        // Into a running turn, while it switches.
        let out = t.set_mode(Some(PermissionMode::AskAll), None);
        assert!(matches!(&out[..], [Out::Send(_)]));
        assert!(prompts(&t.steer_with("wait", &[])).is_empty());
        let out = t.interrupt();
        assert_eq!(not(&out), ["Not sent: wait"]);
        assert!(
            !out.iter()
                .any(|o| matches!(o, Out::Event(HarnessEvent::Unsent)))
        );

        // Held over the end of its turn, it isn't what begins the next one.
        for stops in [true, false] {
            let (mut t, id) = started(pick(Some(PermissionMode::ReadOnly), None), NEW);
            t.on_value(&answered(&id, json!({"current_permission_mode": "plan"})));
            t.start_turn("go");
            let out = t.set_mode(Some(PermissionMode::AskAll), None);
            let [Out::Send(switch)] = &out[..] else {
                panic!()
            };
            t.steer_with("first", &[]);
            t.on_value(&json!({"type": "result", "subtype": "success", "is_error": false}));
            t.start_turn("second");
            let out = if stops {
                t.interrupt()
            } else {
                let mode = json!({"mode": "bypassPermissions"});
                let out = t.on_value(&answered(&switch["request_id"], mode));
                assert!(failed(&out).is_some());
                out
            };
            assert_eq!(not(&out).last().unwrap(), "Not sent: first");
            assert!(!not(&out).contains(&"Not sent: second".into()));
        }

        // A turn of Claude's own that ends meanwhile isn't the one that waits.
        let (mut t, id) = started(pick(Some(PermissionMode::ReadOnly), None), NEW);
        t.start_turn("go");
        let ended = json!({"type": "result", "subtype": "success", "is_error": false});
        let ends = |out: &[Out]| {
            out.iter()
                .any(|o| matches!(o, Out::Event(HarnessEvent::TurnCompleted { .. })))
        };
        assert!(!ends(&t.on_value(&ended)));
        let out = t.on_value(&answered(&id, json!({"current_permission_mode": "plan"})));
        assert_eq!(prompts(&out), ["go"]);
        assert!(ends(&t.on_value(&ended)));

        // Refused: a message into the turn doesn't go either.
        let (mut t, id) = started(pick(Some(PermissionMode::ReadOnly), None), NEW);
        t.start_turn("go");
        let out = t.on_value(&answered(&id, json!({"current_permission_mode": "auto"})));
        let why = failed(&out).unwrap();
        assert!(why.contains("Pick another mode"), "{why}");
        assert!(prompts(&t.steer_with("psst", &[])).is_empty());
    }

    /// With none picked Claude works in whichever it has.
    #[test]
    fn a_mode_nobody_picked_holds_nothing_back() {
        let (mut t, id) = started(open(), NEW);
        t.start_turn("go");
        let answer = json!({"current_permission_mode": "bypassPermissions"});
        let out = t.on_value(&answered(&id, answer));
        assert_eq!(prompts(&out), ["go"]);
        let now = (Some(PermissionMode::Auto), Some("bypassPermissions"));
        assert_eq!(in_mode(&out), Some(now));
        let sure =
            |o: &Out| matches!(o, Out::Event(HarnessEvent::InMode { now, .. }) if !now.unsure);
        assert!(!out.iter().any(sure), "it may do more");

        // One too old to say so stays in the one it was started with.
        let (mut t, id) = started(pick(Some(PermissionMode::ReadOnly), None), NEW);
        t.on_value(&answered(&id, json!({})));
        let out = t.set_mode(Some(PermissionMode::FullAccess), None);
        let [Out::Send(v)] = &out[..] else { panic!() };
        let no = json!({"type": "control_response", "response":
            {"subtype": "error", "request_id": v["request_id"], "error": "not now"}});
        let out = t.on_value(&no);
        let stays = (Some(PermissionMode::ReadOnly), Some("plan"));
        assert_eq!(in_mode(&out), Some(stays));
        assert_eq!(prompts(&t.start_turn("go")), ["go"]);

        // None is too much where full access was picked.
        let (mut t, id) = started(pick(Some(PermissionMode::FullAccess), None), NEW);
        t.start_turn("go");
        let out = t.on_value(&answered(
            &id,
            json!({"current_permission_mode": "dontAsk"}),
        ));
        assert_eq!(prompts(&out), ["go"]);
        let now = (Some(PermissionMode::ReadOnly), Some("dontAsk"));
        assert_eq!(in_mode(&out), Some(now));
    }

    /// The thread shows no less than Claude may do: others go by that.
    #[test]
    fn a_mode_that_allows_more_than_the_thread_shows_is_said() {
        use PermissionMode::*;
        let status =
            |mode: &str| json!({"type": "system", "subtype": "status", "permissionMode": mode});
        for picked in [pick(Some(Auto), None), open()] {
            let (mut t, id) = started(picked, NEW);
            let out = t.on_value(&answered(
                &id,
                json!({"current_permission_mode": "default"}),
            ));
            assert_eq!(in_mode(&out), Some((Some(AskAll), Some("manual"))));
            for (mode, now) in [
                (
                    "acceptEdits",
                    Some((Some(AcceptEdits), Some("acceptEdits"))),
                ),
                ("acceptEdits", None),
                // Claude plans by itself for a while.
                ("plan", None),
                ("auto", Some((Some(Auto), None))),
                ("default", None),
                ("auto", None),
            ] {
                assert_eq!(in_mode(&t.on_value(&status(mode))), now, "{mode}");
            }
        }
    }

    /// Claude says which mode it is in, also when it leaves one by itself.
    #[test]
    fn claude_leaving_the_picked_mode_is_noticed() {
        let status =
            |mode: &str| json!({"type": "system", "subtype": "status", "permissionMode": mode});
        let init = |mode: &str| json!({"type": "system", "subtype": "init", "session_id": "S", "permissionMode": mode});
        let ready = |level| {
            let (mut t, id) = started(pick(Some(level), None), NEW);
            let is = t.told.clone();
            t.on_value(&answered(&id, json!({"current_permission_mode": is})));
            t
        };
        let runs = |t: &mut Translator| !prompts(&t.start_turn("go")).is_empty();
        for said in [&status as &dyn Fn(&str) -> Value, &init] {
            for (mode, may) in [
                ("manual", true),
                ("default", true),
                ("plan", true),
                ("bypassPermissions", false),
                ("new", false),
                ("dontAsk", false),
                ("", true),
                (&"m".repeat(1 << 20), true),
            ] {
                let mut t = ready(PermissionMode::AskAll);
                t.on_value(&said(mode));
                assert_eq!(runs(&mut t), may, "{:.20}", mode);
            }
        }
        // Back in it, it may go on.
        let mut t = ready(PermissionMode::AskAll);
        t.on_value(&status("bypassPermissions"));
        assert!(!runs(&mut t));
        t.on_value(&status("default"));
        assert!(runs(&mut t));

        // The answer to a switch says where it went.
        for (now, may) in [("plan", true), ("bypassPermissions", false)] {
            let mut t = ready(PermissionMode::FullAccess);
            let out = t.set_mode(Some(PermissionMode::ReadOnly), None);
            let [Out::Send(v)] = &out[..] else { panic!() };
            t.on_value(&answered(&v["request_id"], json!({"mode": now})));
            assert_eq!(runs(&mut t), may, "{now}");
        }
    }

    /// However many picks are under way, and whatever becomes of each, no
    /// message goes while Claude may do more than the last one allows.
    #[test]
    fn picks_in_a_row_end_in_the_last_one() {
        let level = |id: &str| loft_harness::modes::level(id).unwrap();
        let ids = ["plan", "manual", "bypassPermissions"];
        for case in 0..3 * 3 * 8 {
            let picks = [case % 3, case / 3 % 3].map(|i| ids[i]);
            let yes = [0, 1].map(|n| (case / 9) >> n & 1 == 1);
            let turn = case / 36 == 1;
            let (mut t, id) = started(pick(Some(PermissionMode::FullAccess), None), NEW);
            t.on_value(&answered(
                &id,
                json!({"current_permission_mode": "bypassPermissions"}),
            ));
            if turn {
                assert_eq!(prompts(&t.start_turn("first")), ["first"]);
            }
            let asked = picks.map(|p| {
                let out = t.set_mode(Some(level(p)), None);
                let [Out::Send(v)] = &out[..] else { panic!() };
                assert_eq!(
                    v["request"],
                    json!({"subtype": "set_permission_mode", "mode": p})
                );
                v["request_id"].clone()
            });
            let mut out = t.steer_with("go", &[]);
            assert!(prompts(&out).is_empty());
            let mut is_in = "bypassPermissions";
            for n in 0..2 {
                let answer = if yes[n] {
                    is_in = picks[n];
                    answered(&asked[n], json!({}))
                } else {
                    json!({"type": "control_response", "response":
                        {"subtype": "error", "request_id": asked[n], "error": "not now"}})
                };
                assert!(prompts(&out).is_empty(), "{case}: before the last answer");
                out.extend(t.on_value(&answer));
            }
            let runs = level(is_in) <= level(picks[1]);
            assert_eq!(
                prompts(&out).len(),
                usize::from(runs),
                "{case}: {is_in} for {picks:?}"
            );
            let not = |o: &Out| matches!(o, Out::Event(HarnessEvent::Notice { text, .. }) if text == "Not sent: go");
            assert_eq!(out.iter().any(not), !runs && turn, "{case}");
            assert_eq!(failed(&out).is_some(), !runs && !turn, "{case}");
        }
    }

    #[test]
    fn the_limits_are_asked_for_without_what_used_them_up() {
        let mut t = Translator::new();
        let (id, asked) = t.limits();
        assert_eq!(
            asked["request"],
            json!({"subtype": "get_usage", "skip_behaviors": true})
        );
        let answer = json!({"type": "control_response", "response": {"subtype": "success",
            "request_id": id, "response": {"rate_limits": {"limits": []}}}});
        let out = t.on_line(&answer.to_string());
        assert!(
            matches!(out.as_slice(), [Out::Reply { request_id: to, result: Ok(v) }] if *to == id && v["rate_limits"].is_object()),
            "{out:?}"
        );
    }

    #[test]
    fn model_catalog_from_initialize() {
        let v = json!({"type": "control_response", "response": {"subtype": "success", "request_id": "loft_1", "response": {"models": [
            {"value": "default", "resolvedModel": "claude-opus-5-5", "displayName": "Default (recommended)"},
            {"value": "opus", "resolvedModel": "claude-opus-5-5", "displayName": "Opus 5.5", "description": "Complex work",
             "supportsEffort": true, "supportedEffortLevels": ["low", "medium", "high", "xhigh", "max"]},
            {"value": "claude-haiku-4-5", "resolvedModel": "claude-haiku-4-5", "displayName": "Haiku 4.5"},
            {"value": "old", "displayName": "Old", "disabled": true}
        ]}}});
        let models = models(&v);
        assert_eq!(models.len(), 2, "default row folded in, disabled dropped");
        assert_eq!(models[0].id, "opus");
        assert!(models[0].is_default);
        assert_eq!(models[0].resolved_id.as_deref(), Some("claude-opus-5-5"));
        assert_eq!(models[0].efforts.len(), 5);
        assert!(!models[1].is_default);
        assert_eq!(models[1].resolved_id, None, "same as the id");
        assert!(models[1].efforts.is_empty());
    }

    /// A line can hold anything the agent read, a key too.
    #[test]
    fn a_line_that_is_not_json_stays_out_of_the_log() {
        #[derive(Clone, Default)]
        struct Log(std::sync::Arc<std::sync::Mutex<Vec<u8>>>);
        impl std::io::Write for Log {
            fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
                self.0.lock().unwrap().extend(bytes);
                Ok(bytes.len())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        let log = Log::default();
        let writer = log.clone();
        let subscriber = tracing_subscriber::fmt()
            .with_max_level(tracing::Level::TRACE)
            .with_writer(move || writer.clone())
            .finish();
        tracing::subscriber::with_default(subscriber, || {
            for line in ["hunter2", "{\"key\": \"hunter2\"", "{\"key\": hunter2}"] {
                assert!(Translator::new().on_line(line).is_empty());
            }
        });
        let log = String::from_utf8(log.0.lock().unwrap().clone()).unwrap();
        assert_eq!(log.matches("unparseable").count(), 3, "{log}");
        assert!(!log.contains("hunter2"), "{log}");
    }

    fn replay(fixture: &str) -> (Translator, Vec<Out>) {
        let mut t = Translator::new();
        let mut out = t.start_turn("prompt");
        for line in fixture.lines().filter(|l| !l.trim().is_empty()) {
            out.extend(t.on_line(line));
        }
        (t, out)
    }

    /// A turn's worth of lines: what came out, as events.
    fn turn(t: &mut Translator, lines: &[Value]) -> Vec<HarnessEvent> {
        let mut out = t.start_turn("prompt");
        for line in lines {
            out.extend(t.on_line(&line.to_string()));
        }
        out.into_iter()
            .filter_map(|o| match o {
                Out::Event(e) => Some(e),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn a_request_that_failed_is_the_turns_error_not_a_reply() {
        let said = "Failed to authenticate: this login reached its time limit";
        let answer = json!({"type": "assistant", "error": "authentication_failed",
            "message": {"id": "m1", "content": [{"type": "text", "text": said}]}});
        let failed = |result: &str| json!({"type": "result", "subtype": "success", "is_error": true, "result": result});
        let replies = |events: &[HarnessEvent]| {
            events
                .iter()
                .filter(|e| {
                    matches!(
                        e,
                        HarnessEvent::ItemStarted {
                            body: ItemBody::AssistantMessage { .. },
                            ..
                        }
                    )
                })
                .count()
        };
        let error = |events: &[HarnessEvent]| {
            events.iter().find_map(|e| match e {
                HarnessEvent::TurnCompleted { error, .. } => error.clone(),
                _ => None,
            })
        };
        let is_out = |events: &[HarnessEvent]| {
            let at = |is: fn(&HarnessEvent) -> bool| events.iter().position(is);
            let over = at(|event| matches!(event, HarnessEvent::TurnCompleted { .. }));
            at(|event| matches!(event, HarnessEvent::SignedOut)).is_some_and(|at| Some(at) < over)
        };
        let mut t = Translator::new();
        let events = turn(&mut t, &[answer.clone(), failed(said)]);
        assert_eq!(replies(&events), 0);
        assert!(is_out(&events));
        assert_eq!(error(&events).as_deref(), Some(said));
        // A result that says nothing: what the message said is the error.
        let events = turn(&mut t, &[answer, failed("")]);
        assert_eq!(error(&events).as_deref(), Some(said));
        // An ordinary reply is still one, and isn't kept for a later turn.
        let reply = json!({"type": "assistant",
            "message": {"id": "m2", "content": [{"type": "text", "text": "hi"}]}});
        let events = turn(&mut t, &[reply, failed("")]);
        assert_eq!(replies(&events), 1);
        assert!(!is_out(&events));
        assert_eq!(error(&events).as_deref(), Some("success"));
    }

    /// A tool of Claude's ran and answered `result` (its structured form);
    /// whether Claude then said it will, or won't, wake by itself.
    fn ran(t: &mut Translator, id: &str, tool: &str, result: Value, is_error: bool) -> Vec<bool> {
        let call = json!({"type": "assistant", "message": {"id": id,
            "content": [{"type": "tool_use", "id": id, "name": tool, "input": {}}]}});
        let answer = json!({"type": "user", "message": {"role": "user", "content": [
            {"type": "tool_result", "tool_use_id": id, "content": "ok", "is_error": is_error}]},
            "tool_use_result": result});
        wakes(&turn_events(t, &[call, answer]))
    }

    fn turn_events(t: &mut Translator, lines: &[Value]) -> Vec<HarnessEvent> {
        lines
            .iter()
            .flat_map(|v| t.on_line(&v.to_string()))
            .filter_map(|out| match out {
                Out::Event(e) => Some(e),
                _ => None,
            })
            .collect()
    }

    fn wakes(events: &[HarnessEvent]) -> Vec<bool> {
        events
            .iter()
            .filter_map(|e| match e {
                HarnessEvent::Holds(on) => Some(*on),
                _ => None,
            })
            .collect()
    }

    /// The last moment there is, and one long gone.
    const NEVER: i64 = i64::MAX;
    const PAST: i64 = 1;
    const NONE: [bool; 0] = [];

    #[test]
    fn jobs_claude_set_itself_keep_it_until_they_are_gone() {
        let done = json!({"type": "result", "subtype": "success", "is_error": false, "result": ""});
        let mut t = Translator::new();
        // One that failed sets nothing.
        let refused = ran(&mut t, "c0", "CronCreate", json!("Error"), true);
        assert_eq!(refused, NONE);
        let hourly =
            json!({"id": "a", "humanSchedule": "hourly", "recurring": true, "nextFireAt": PAST});
        assert_eq!(ran(&mut t, "c1", "CronCreate", hourly, false), [true]);
        // One that repeats stays however often it has run.
        assert_eq!(
            wakes(&turn_events(&mut t, std::slice::from_ref(&done))),
            NONE
        );
        let once =
            json!({"id": "b", "humanSchedule": "once", "recurring": false, "nextFireAt": NEVER});
        assert_eq!(ran(&mut t, "c2", "CronCreate", once, false), NONE);
        assert_eq!(
            ran(&mut t, "d1", "CronDelete", json!({"id": "a"}), false),
            NONE
        );
        assert_eq!(
            ran(&mut t, "d2", "CronDelete", json!({"id": "b"}), false),
            [false]
        );
        // One that runs once is over at the end of the turn it began.
        let now =
            json!({"id": "c", "humanSchedule": "once", "recurring": false, "nextFireAt": PAST});
        assert_eq!(ran(&mut t, "c3", "CronCreate", now, false), [true]);
        assert_eq!(wakes(&turn_events(&mut t, &[done])), [false]);
    }

    #[test]
    fn a_wakeup_claude_set_itself_keeps_it_until_it_is_stopped() {
        let mut t = Translator::new();
        let later = json!({"scheduledFor": NEVER, "clampedDelaySeconds": 600, "wasClamped": false});
        assert_eq!(
            ran(&mut t, "w1", "ScheduleWakeup", later.clone(), false),
            [true]
        );
        // The next one takes its place.
        assert_eq!(ran(&mut t, "w2", "ScheduleWakeup", later, false), NONE);
        let stop = json!({"scheduledFor": 0, "stopped": true});
        assert_eq!(ran(&mut t, "w3", "ScheduleWakeup", stop, false), [false]);
        // A CLI that doesn't say what it set: kept.
        assert_eq!(
            ran(&mut t, "w4", "ScheduleWakeup", Value::Null, false),
            [true]
        );
        // One whose time has come is over with the turn it began.
        let mut t = Translator::new();
        let now = json!({"scheduledFor": PAST, "clampedDelaySeconds": 60, "wasClamped": false});
        assert_eq!(ran(&mut t, "w5", "ScheduleWakeup", now, false), [true]);
        let done = json!({"type": "result", "subtype": "success", "is_error": false, "result": ""});
        assert_eq!(wakes(&turn_events(&mut t, &[done])), [false]);
        // Another tool sets nothing.
        let mut t = Translator::new();
        assert_eq!(ran(&mut t, "b1", "Bash", json!({"id": "a"}), false), NONE);
    }

    #[test]
    fn claude_is_asked_for_a_name_and_its_answer_is_one() {
        let mut t = Translator::new();
        assert!(t.ask_name("/compact").is_empty());
        assert!(t.ask_name("  ").is_empty());
        let long = format!("fix it{}", "x".repeat(MAX_NAME_CHARS));
        let asked = t.ask_name(&long);
        let [Out::Send(request)] = asked.as_slice() else {
            panic!("{asked:?}");
        };
        assert_eq!(request["request"]["subtype"], "generate_session_title");
        let description = request["request"]["description"].as_str().unwrap();
        assert_eq!(description.len(), MAX_NAME_CHARS);
        let answer = |response: Value| {
            json!({"type": "control_response", "response": {
                "subtype": "success", "request_id": request["request_id"], "response": response}})
        };
        let named = answer(json!({"title": "Fix it"}));
        let events = turn_events(&mut t, std::slice::from_ref(&named));
        assert!(matches!(&events[..], [HarnessEvent::Title(name)] if name == "Fix it"));
        // Asked once, answered once.
        assert!(turn_events(&mut t, &[named]).is_empty());
        // No name, or a refusal: nothing is said about it.
        let asked = t.ask_name("fix it");
        let [Out::Send(request)] = asked.as_slice() else {
            panic!("{asked:?}");
        };
        let refused = json!({"type": "control_response", "response": {
            "subtype": "error", "request_id": request["request_id"], "error": "unknown"}});
        assert!(turn_events(&mut t, &[refused]).is_empty());
    }

    fn limit_of(events: &[HarnessEvent]) -> Option<loft_harness::LimitHit> {
        events.iter().find_map(|e| match e {
            HarnessEvent::LimitReached(hit) => Some(*hit),
            _ => None,
        })
    }

    #[test]
    fn a_turn_the_plan_limit_ends_says_so_and_when_it_resets() {
        let later = now_ms() / 1000 + 3600;
        let refused = json!({"type": "result", "subtype": "success", "is_error": true,
            "result": "You've hit your limit · resets 3pm"});
        let rejected = |which: &str, resets: i64| {
            json!({"type": "rate_limit_event", "rate_limit_info": {
                "status": "rejected", "rateLimitType": which, "resetsAt": resets,
                "isUsingOverage": false}})
        };
        let mut t = Translator::new();
        let events = turn(
            &mut t,
            &[
                rejected("five_hour", later),
                rejected("seven_day", later + 7200),
                refused.clone(),
            ],
        );
        // Both have to reset: the later one counts.
        assert_eq!(
            limit_of(&events).unwrap().resets_at_ms,
            Some((later + 7200) * 1000)
        );
        let last = events.len() - 1;
        assert!(matches!(events[last - 1], HarnessEvent::LimitReached(_)));
        assert!(matches!(
            &events[last],
            HarnessEvent::TurnCompleted { status: TurnStatus::Failed, error: Some(e), .. }
                if e.contains("hit your limit")
        ));

        // Fine again: a turn that fails after that failed for something else.
        let fine = |which: &str| {
            json!({"type": "rate_limit_event",
                "rate_limit_info": {"status": "allowed", "rateLimitType": which}})
        };
        let other = json!({"type": "result", "subtype": "error_during_execution",
            "is_error": true, "result": "boom"});
        let events = turn(
            &mut t,
            &[fine("five_hour"), fine("seven_day"), other.clone()],
        );
        assert_eq!(limit_of(&events), None);

        // Extra usage covers it: not a stop.
        let covered = json!({"type": "rate_limit_event", "rate_limit_info": {
            "status": "rejected", "rateLimitType": "five_hour", "resetsAt": later,
            "overageStatus": "allowed"}});
        assert_eq!(limit_of(&turn(&mut t, &[covered, other.clone()])), None);

        // A limit that reset since, never taken back, isn't one any more.
        let mut t = Translator::new();
        let events = turn(&mut t, &[rejected("five_hour", later - 7200), other]);
        assert_eq!(limit_of(&events), None);

        // A refused answer with nothing said about when: a limit, reset unknown.
        let answer = json!({"type": "assistant", "error": "rate_limit",
            "message": {"id": "m1", "content": []}});
        let events = turn(&mut t, &[answer, refused.clone()]);
        assert_eq!(limit_of(&events).unwrap().resets_at_ms, None);
        // The refusal's own record of the limit is read too.
        let answer = json!({"type": "assistant", "error": "rate_limit",
            "api_error_params": {"rate_limit_info": {
                "status": "rejected", "rateLimitType": "five_hour", "resetsAt": later}},
            "message": {"id": "m2", "content": []}});
        let events = turn(&mut t, &[answer, refused]);
        assert_eq!(limit_of(&events).unwrap().resets_at_ms, Some(later * 1000));

        // A turn that completes says nothing, whatever was said before it.
        let mut t = Translator::new();
        let done =
            json!({"type": "result", "subtype": "success", "is_error": false, "result": "ok"});
        assert_eq!(
            limit_of(&turn(&mut t, &[rejected("five_hour", later), done])),
            None
        );
    }

    fn events(out: &[Out]) -> Vec<&HarnessEvent> {
        out.iter()
            .filter_map(|o| match o {
                Out::Event(e) => Some(e),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn a_view_is_passed_on_while_it_is_written() {
        let mut t = Translator::new();
        let mut out = t.start_turn("prompt");
        let event = |event: Value| {
            serde_json::json!({ "type": "stream_event", "api_message_id": "msg_1", "event": event })
                .to_string()
        };
        let html = format!("<h1>Sizes</h1>{}", "<p>row</p>".repeat(80));
        let whole = serde_json::json!({ "title": "Sizes", "html": html });
        let json = whole.to_string();
        out.extend(t.on_line(&event(serde_json::json!({
            "type": "content_block_start", "index": 1,
            "content_block": { "type": "tool_use", "id": "toolu_1",
                               "name": "mcp__agentloft__show_ui", "input": {} }
        }))));
        // The input arrives a few characters at a time.
        for piece in json.as_bytes().chunks(37) {
            out.extend(t.on_line(&event(serde_json::json!({
                "type": "content_block_delta", "index": 1,
                "delta": { "type": "input_json_delta",
                           "partial_json": std::str::from_utf8(piece).unwrap() }
            }))));
        }
        out.extend(t.on_line(&event(
            serde_json::json!({ "type": "content_block_stop", "index": 1 }),
        )));
        // The message itself, whole: its tool call is the one already started.
        out.extend(
            t.on_line(
                &serde_json::json!({
                    "type": "assistant",
                    "message": { "id": "msg_1", "content": [
                        { "type": "tool_use", "id": "toolu_1",
                          "name": "mcp__agentloft__show_ui", "input": whole }
                    ]}
                })
                .to_string(),
            ),
        );
        let evs = events(&out);
        let started: Vec<_> = evs
            .iter()
            .filter_map(|e| match e {
                HarnessEvent::ItemStarted {
                    native_id, body, ..
                } => Some((native_id, body)),
                _ => None,
            })
            .collect();
        assert_eq!(started.len(), 1, "one item, started once");
        assert_eq!(started[0].0, "toolu_1");
        assert!(matches!(started[0].1, ItemBody::ToolCall { input, .. }
            if input[loft_view::PARTIAL] == true));
        let inputs: Vec<(&Value, bool)> = evs
            .iter()
            .filter_map(|e| match e {
                HarnessEvent::ToolInput { input, partial, .. } => Some((input, *partial)),
                _ => None,
            })
            .collect();
        let (last, earlier) = inputs.split_last().unwrap();
        assert!(earlier.len() >= 2, "it was passed on as it grew");
        let mut seen = 0;
        for (input, partial) in earlier {
            assert!(partial);
            let so_far = input["html"].as_str().unwrap();
            assert!(html.starts_with(so_far) && so_far.len() >= seen);
            seen = so_far.len();
        }
        assert_eq!(*last, (&whole, false), "and once more, whole");
    }

    #[test]
    fn a_suggestion_follows_the_turn() {
        // Recorded with `--prompt-suggestions`: the guess comes after the
        // result, once the turn is over.
        let (t, out) = replay(include_str!("../fixtures/2.1.322-prompt-suggestion.jsonl"));
        let evs = events(&out);
        let done = evs
            .iter()
            .position(|e| matches!(e, HarnessEvent::TurnCompleted { .. }))
            .expect("the turn completes");
        assert!(matches!(
            &evs[done + 1..],
            [HarnessEvent::PromptSuggestion(s)] if s == "run it to check that both functions work"
        ));
        assert!(!t.turn_active());
        let mut t = Translator::new();
        let blank = json!({"type": "prompt_suggestion", "suggestion": "  "});
        assert!(t.on_line(&blank.to_string()).is_empty());
    }

    #[test]
    fn an_image_read_keeps_the_picture() {
        // Recorded: Read of a 4×4 PNG. Its result is the picture alone.
        let (_, out) = replay(include_str!("../fixtures/2.1.345-image-read.jsonl"));
        let evs = events(&out);
        let images = evs
            .iter()
            .find_map(|e| match e {
                HarnessEvent::ItemCompleted {
                    tool_result: Some(result),
                    ..
                } => Some(result.images.clone()),
                _ => None,
            })
            .expect("the Read completes");
        assert_eq!(images.len(), 1);
        assert_eq!(images[0].mime, "image/png");
        assert!(images[0].data.starts_with("iVBORw0KGgo"));
        assert!(matches!(
            evs.last(),
            Some(HarnessEvent::TurnCompleted {
                status: TurnStatus::Completed,
                ..
            })
        ));
    }

    #[test]
    fn text_turn_streams_and_completes() {
        let (_, out) = replay(include_str!("../fixtures/2.1.319-text-turn.jsonl"));
        let evs = events(&out);
        assert!(matches!(evs[0], HarnessEvent::TurnStarted));
        assert!(evs.iter().any(|e| matches!(e, HarnessEvent::SessionReady { native_session_id, .. } if native_session_id == "11111111-2222-4333-8444-555555555556")));
        let streamed: String = evs
            .iter()
            .filter_map(|e| match e {
                HarnessEvent::ItemDelta { text, .. } => Some(text.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(streamed.trim(), "pong");
        // The full assistant message must not duplicate the streamed item.
        let started = evs
            .iter()
            .filter(|e| matches!(e, HarnessEvent::ItemStarted { .. }))
            .count();
        assert_eq!(started, 1);
        match evs.last().unwrap() {
            HarnessEvent::TurnCompleted { status, usage, .. } => {
                assert_eq!(*status, TurnStatus::Completed);
                let usage = usage.as_ref().unwrap();
                assert_eq!((usage.output_tokens, usage.duration_ms), (4, Some(1219)));
                // Nothing said what the session had cost before this turn.
                assert_eq!(usage.cost_usd, None);
            }
            other => panic!("expected TurnCompleted, got {other:?}"),
        }
    }

    #[test]
    fn tool_approval_round_trip() {
        let fixture = include_str!("../fixtures/2.1.319-tool-approval.jsonl");
        let mut t = Translator::new();
        let mut out = t.start_turn("prompt");
        let mut request_id = None;
        for line in fixture.lines().filter(|l| !l.trim().is_empty()) {
            let produced = t.on_line(line);
            for o in &produced {
                if let Out::Event(HarnessEvent::RequestOpened {
                    native_id,
                    title,
                    options,
                    related_item,
                    ..
                }) = o
                {
                    assert!(title.starts_with("Bash:"), "{title}");
                    assert_eq!(options.len(), 4);
                    assert!(related_item.is_some());
                    request_id = Some(native_id.clone());
                }
            }
            out.extend(produced);
            // Answer the approval right where the CLI asked.
            if let Some(id) = request_id.take() {
                let reply = t.respond(&id, DecisionKind::AllowSession, None);
                match &reply[0] {
                    Out::Send(v) => {
                        assert_eq!(v["response"]["response"]["behavior"], "allow");
                        let perms = v["response"]["response"]["updatedPermissions"]
                            .as_array()
                            .unwrap();
                        assert_eq!(perms.len(), 1);
                        assert_eq!(perms[0]["destination"], "session");
                    }
                    other => panic!("expected Send, got {other:?}"),
                }
                out.extend(reply);
            }
        }
        let evs = events(&out);
        let tool_done = evs.iter().find_map(|e| match e {
            HarnessEvent::ItemCompleted {
                tool_result: Some(r),
                status,
                ..
            } => Some((r, *status)),
            _ => None,
        });
        let (_, status) = tool_done.expect("tool call completed");
        assert_eq!(status, ItemStatus::Completed);
        assert!(
            evs.iter()
                .any(|e| matches!(e, HarnessEvent::RequestResolved { .. }))
        );
        assert!(matches!(
            evs.last().unwrap(),
            HarnessEvent::TurnCompleted {
                status: TurnStatus::Completed,
                ..
            }
        ));
    }

    fn completed(out: &[Out]) -> bool {
        events(out)
            .iter()
            .any(|e| matches!(e, HarnessEvent::TurnCompleted { .. }))
    }

    const RESULT: &str = r#"{"type":"result","subtype":"success","is_error":false,"result":"ok"}"#;

    #[test]
    fn a_message_sent_mid_turn_keeps_the_turn_going() {
        let mut t = Translator::new();
        t.start_turn("write a story");
        t.on_line(r#"{"type":"user","isReplay":true,"message":{"role":"user","content":"write a story"}}"#);
        // Into the running turn: no new turn starts.
        let out = t.steer_with("now say BANANA", &[]);
        assert!(matches!(&out[..], [Out::Send(v)] if v["message"]["content"] == "now say BANANA"));
        t.on_line(&asks("a", "Bash", json!({"command": "ls"})));
        // Claude finished before taking it in: it goes on with it, so the
        // turn isn't over yet, nor is what a subagent asks.
        assert!(!completed(&t.on_line(RESULT)));
        assert!(!t.respond("a#1", DecisionKind::AllowOnce, None).is_empty());
        assert!(t.turn_active());
        t.on_line(r#"{"type":"user","isReplay":true,"message":{"role":"user","content":"now say BANANA"}}"#);
        assert!(completed(&t.on_line(RESULT)));
        assert!(!t.turn_active());
    }

    #[test]
    fn a_message_taken_in_mid_turn_ends_with_the_turn() {
        let mut t = Translator::new();
        t.start_turn("run a command");
        t.on_line(r#"{"type":"user","isReplay":true,"message":{"role":"user","content":"run a command"}}"#);
        t.steer_with("also say BANANA", &[]);
        t.on_line(r#"{"type":"user","isReplay":true,"message":{"role":"user","content":"also say BANANA"}}"#);
        assert!(completed(&t.on_line(RESULT)));
    }

    #[test]
    fn without_echoes_turns_end_as_before() {
        let mut t = Translator::new();
        t.start_turn("x");
        t.steer_with("y", &[]);
        assert!(completed(&t.on_line(RESULT)));
    }

    /// A result: what it used itself, and the session's total so far.
    fn result(tokens: u64, ms: u64, total: f64) -> String {
        json!({
            "type": "result", "subtype": "success", "is_error": false, "result": "ok",
            "duration_ms": ms, "total_cost_usd": total,
            "usage": {"input_tokens": tokens, "output_tokens": 1},
        })
        .to_string()
    }

    fn used(out: &[Out]) -> Usage {
        events(out)
            .iter()
            .find_map(|e| match e {
                HarnessEvent::TurnCompleted { usage, .. } => usage.clone(),
                _ => None,
            })
            .expect("a finished turn with its usage")
    }

    fn tokens(parts: [u64; 5], models: &[(&str, u64)]) -> Tokens {
        let [cache_read, cache_write, new_input, answer, thinking] = parts;
        Tokens {
            total: parts.iter().sum(),
            cache_read: Some(cache_read),
            cache_write: Some(cache_write),
            new_input: Some(new_input),
            input: None,
            answer: Some(answer),
            thinking: Some(thinking).filter(|n| *n > 0),
            models: models
                .iter()
                .map(|(name, total)| loft_harness::counts::model(name, *total))
                .collect(),
        }
    }

    #[test]
    fn a_turn_says_what_the_reply_and_the_whole_chat_used() {
        let (_, out) = replay(include_str!("../fixtures/2.1.322-prompt-suggestion.jsonl"));
        let usage = used(&out);
        // The reply is the main conversation's, and the models are all that
        // worked meanwhile.
        let reply = tokens(
            [48_825, 990, 4, 218, 0],
            &[("claude-sonnet-5-5", 510 + 223 + 72_785 + 1_045)],
        );
        assert_eq!(usage.reply, Some(reply));
        // The conversation had begun before this process.
        let whole = tokens(
            [105_769, 13_621, 514, 374, 0],
            &[("claude-sonnet-5-5", 120_278)],
        );
        let whole = ChatCount {
            tokens: Some(whole),
            cost_usd: Some(0.0698289),
            ..ChatCount::default()
        };
        assert_eq!(usage.whole, Some(whole.into()));

        // The thinking is told apart from the answer that Claude counts it in.
        let (_, out) = replay(include_str!("../fixtures/2.1.323-resumed-subagent.jsonl"));
        let reply = tokens(
            [116_815, 18_054, 10, 780 - 341, 341],
            &[("claude-haiku-5-5", 18 + 1_211 + 161_215 + 36_004)],
        );
        assert_eq!(used(&out).reply, Some(reply));

        // An older Claude says nothing by model.
        let (_, out) = replay(include_str!("../fixtures/2.1.319-text-turn.jsonl"));
        let usage = used(&out);
        assert_eq!(usage.reply, Some(tokens([0, 37_120, 2, 4, 0], &[])));
        assert_eq!(usage.whole.unwrap().tokens, None);
    }

    /// `/context` and the like: Claude answers them by itself.
    #[test]
    fn a_turn_without_tokens_has_no_reply() {
        let mut t = Translator::new();
        t.start_turn("/context");
        let usage = used(&t.on_line(
            r#"{"type":"result","subtype":"success","is_error":false,"result":"ok",
            "usage":{"input_tokens":0,"output_tokens":0}}"#,
        ));
        assert_eq!((usage.reply, usage.whole), (None, None));
    }

    #[test]
    fn a_cost_is_spent_only_with_a_key_and_no_plan() {
        let session = json!({"total_cost_usd": 0.0});
        let no_plan = json!({"session": session, "subscription_type": null});
        let on_plan = json!({"session": session, "subscription_type": "max"});
        for (answer, key, at_rates) in [
            (&no_plan, Some("ANTHROPIC_API_KEY"), false),
            (&on_plan, Some("ANTHROPIC_API_KEY"), true),
            // What 2.1.358 says with a plan's token in its environment.
            (&no_plan, Some("none"), true),
            // An older Claude doesn't say: then nobody claims it was spent.
            (&no_plan, None, true),
            (&json!({"session": session}), Some("user"), true),
        ] {
            let mut t = Translator::new();
            let ask = t.ask_cost_so_far();
            t.on_value(&json!({"type": "control_response", "response": {
                "subtype": "success", "request_id": ask["request_id"], "response": answer,
            }}));
            t.start_turn("x");
            t.on_value(&json!({"type": "system", "subtype": "init", "session_id": "s", "apiKeySource": key}));
            let usage = used(&t.on_line(&result(10, 900, 0.25)));
            assert_eq!((usage.cost_usd, usage.at_rates), (Some(0.25), at_rates));
        }
    }

    /// The session's total, as Claude answers our question at the start.
    fn cost_so_far(t: &mut Translator, total: f64) -> Vec<Out> {
        let ask = t.ask_cost_so_far();
        t.on_value(&json!({"type": "control_response", "response": {
            "subtype": "success", "request_id": ask["request_id"],
            "response": {"session": {"total_cost_usd": total}},
        }}))
    }

    fn cents(usage: &Usage) -> Option<i64> {
        usage.cost_usd.map(|cost| (cost * 100.0).round() as i64)
    }

    #[test]
    fn a_turn_costs_what_the_session_total_grew_by() {
        let mut t = Translator::new();
        // A resumed session: it had already cost half a dollar.
        assert!(cost_so_far(&mut t, 0.50).is_empty());
        t.start_turn("x");
        assert_eq!(cents(&used(&t.on_line(&result(10, 900, 0.75)))), Some(25));
        t.start_turn("y");
        assert_eq!(cents(&used(&t.on_line(&result(10, 900, 0.85)))), Some(10));
    }

    #[test]
    fn a_turn_has_no_cost_while_the_total_before_it_is_unknown() {
        let mut t = Translator::new();
        let ask = t.ask_cost_so_far();
        t.start_turn("x");
        t.on_line(r#"{"type":"assistant","message":{"id":"m1","content":[]}}"#);
        // Too late: this total may count some of the turn under way.
        let late = t.on_value(&json!({"type": "control_response", "response": {
            "subtype": "success", "request_id": ask["request_id"],
            "response": {"session": {"total_cost_usd": 2.0}},
        }}));
        assert!(late.is_empty());
        assert_eq!(used(&t.on_line(&result(10, 900, 2.25))).cost_usd, None);
        // From here on the total is known.
        t.start_turn("y");
        assert_eq!(cents(&used(&t.on_line(&result(10, 900, 2.50)))), Some(25));
    }

    #[test]
    fn a_claude_that_cannot_say_its_cost_is_not_a_warning() {
        let mut t = Translator::new();
        let ask = t.ask_cost_so_far();
        let out = t.on_value(&json!({"type": "control_response", "response": {
            "subtype": "error", "request_id": ask["request_id"], "error": "unknown request",
        }}));
        assert!(out.is_empty());
    }

    #[test]
    fn a_turn_that_went_on_counts_all_of_its_parts() {
        let mut t = Translator::new();
        cost_so_far(&mut t, 1.0);
        t.start_turn("work for a while");
        t.on_line(r#"{"type":"user","isReplay":true,"message":{"role":"user","content":"work for a while"}}"#);
        t.steer_with("stop now", &[]);
        // Claude ends its part, then takes the message in and answers it.
        assert!(!completed(&t.on_line(&result(100, 12_900, 1.07))));
        t.on_line(
            r#"{"type":"user","isReplay":true,"message":{"role":"user","content":"stop now"}}"#,
        );
        let usage = used(&t.on_line(&result(20, 1_300, 1.09)));
        assert_eq!(usage.input_tokens, 120);
        assert_eq!(usage.output_tokens, 2);
        assert_eq!(usage.duration_ms, Some(14_200));
        assert_eq!(usage.reply.as_ref().unwrap().total, 122);
        assert_eq!(cents(&usage), Some(9));
        // The next turn starts from nothing carried over.
        t.start_turn("again");
        let usage = used(&t.on_line(&result(5, 400, 1.10)));
        assert_eq!((usage.input_tokens, usage.duration_ms), (5, Some(400)));
        assert_eq!(cents(&usage), Some(1));
    }

    #[test]
    fn a_message_left_over_after_a_stop_runs_as_its_own_turn() {
        let mut t = Translator::new();
        t.start_turn("x");
        t.on_line(r#"{"type":"user","isReplay":true,"message":{"role":"user","content":"x"}}"#);
        t.steer_with("y", &[]);
        t.interrupt();
        assert!(completed(&t.on_line(RESULT)));
        let out =
            t.on_line(r#"{"type":"user","isReplay":true,"message":{"role":"user","content":"y"}}"#);
        assert!(matches!(events(&out)[..], [HarnessEvent::TurnStarted]));
        assert!(t.turn_active());
    }

    #[test]
    fn each_step_says_how_full_the_context_is() {
        let mut t = Translator::new();
        t.start_turn("x");
        let start = |parent: &str, cached: u64| {
            format!(
                r#"{{"type":"stream_event","parent_tool_use_id":{parent},"event":{{"type":"message_start","message":{{"usage":{{"input_tokens":2,"cache_read_input_tokens":{cached},"cache_creation_input_tokens":100}}}}}}}}"#
            )
        };
        let used = |out: &[Out]| -> Vec<ContextUse> {
            events(out)
                .into_iter()
                .filter_map(|e| match e {
                    HarnessEvent::ContextUsed(c) => Some(*c),
                    _ => None,
                })
                .collect()
        };
        let c = |tokens, window| ContextUse { tokens, window };
        assert_eq!(used(&t.on_line(&start("null", 1000))), [c(1102, None)]);
        // A subagent's context is its own.
        assert!(used(&t.on_line(&start(r#""toolu_sub""#, 5))).is_empty());
        // The whole message repeats the step's usage: nothing new.
        let whole = r#"{"type":"assistant","parent_tool_use_id":null,"message":{"id":"m","content":[],"usage":{"input_tokens":2,"cache_read_input_tokens":1000,"cache_creation_input_tokens":100}}}"#;
        assert!(used(&t.on_line(whole)).is_empty());
        // The result names the window; the largest model's counts.
        let result = r#"{"type":"result","subtype":"success","is_error":false,"result":"ok","modelUsage":{"claude-fable-5-2":{"contextWindow":1000000},"claude-haiku-5-5":{"contextWindow":200000}}}"#;
        let out = t.on_line(result);
        assert_eq!(used(&out), [c(1102, Some(1_000_000))]);
        assert!(completed(&out));
    }

    #[test]
    fn claude_going_on_by_itself_after_a_turn_opens_a_new_one() {
        let mut t = Translator::new();
        t.start_turn("x");
        t.on_line(r#"{"type":"user","isReplay":true,"message":{"role":"user","content":"x"}}"#);
        assert!(completed(&t.on_line(RESULT)));
        // A background subagent's step after the turn doesn't start one.
        let sub = t.on_line(
            r#"{"type":"stream_event","parent_tool_use_id":"toolu_sub","event":{"type":"message_start"}}"#,
        );
        assert!(events(&sub).is_empty());
        assert!(!t.turn_active());
        // A background command finished as the turn ended: Claude takes
        // its notification in and answers it unprompted.
        let out = t.on_line(
            r#"{"type":"stream_event","parent_tool_use_id":null,"event":{"type":"message_start"}}"#,
        );
        assert!(matches!(events(&out)[..], [HarnessEvent::TurnStarted]));
        assert!(t.turn_active());
        assert!(completed(&t.on_line(RESULT)));
        assert!(!t.turn_active());
    }

    #[test]
    fn messages_queued_behind_a_stop_come_back_as_one() {
        let mut t = Translator::new();
        t.start_turn("x");
        t.on_line(r#"{"type":"user","isReplay":true,"message":{"role":"user","content":"x"}}"#);
        t.steer_with("never mind", &[]);
        t.steer_with("it's fine", &[]);
        t.steer_with("on main?", &[]);
        t.interrupt();
        assert!(completed(&t.on_line(RESULT)));
        // Claude 2.1.322 takes all three in as one message after the stop.
        let out = t.on_line(
            r#"{"type":"user","isReplay":true,"message":{"role":"user","content":"never mind\nit's fine\non main?"}}"#,
        );
        assert!(matches!(events(&out)[..], [HarnessEvent::TurnStarted]));
        assert!(completed(&t.on_line(RESULT)), "nothing is left to wait for");
        // A message with a line break of its own is still one message.
        t.start_turn("a\nb");
        t.steer_with("c", &[]);
        t.on_line(r#"{"type":"user","isReplay":true,"message":{"role":"user","content":"a\nb"}}"#);
        assert!(!completed(&t.on_line(RESULT)), "the steer is still to come");
        // Stopping now: Claude is idle and sends no result, so the stop
        // itself ends the turn.
        let out = t.interrupt();
        assert!(events(&out).iter().any(|e| matches!(
            e,
            HarnessEvent::TurnCompleted {
                status: TurnStatus::Interrupted,
                ..
            }
        )));
        assert!(!t.turn_active());
    }

    #[test]
    fn a_missed_echo_doesnt_hold_the_turn_open() {
        let echo = |text: &str| {
            format!(
                r#"{{"type":"user","isReplay":true,"message":{{"role":"user","content":{}}}}}"#,
                serde_json::to_string(text).unwrap()
            )
        };
        let mut t = Translator::new();
        t.start_turn("accept all quests?");
        t.on_line(&echo("accept all quests?"));
        t.steer_with("or maybe allow selected?", &[]);
        t.steer_with("not liking this view", &[]);
        // The first steer's echo never comes.
        t.on_line(&echo("not liking this view"));
        // An echo stands for the messages sent before it too: nothing is
        // left to wait for, and the turn ends with its result.
        assert!(completed(&t.on_line(RESULT)));
        assert!(!t.turn_active());

        // A message whose echo never comes: the turn waits for it, then
        // gives up and ends as it would have.
        t.start_turn("x");
        t.on_line(&echo("x"));
        t.steer_with("lost", &[]);
        assert!(!completed(&t.on_line(RESULT)), "the steer is still to come");
        assert!(t.awaiting_echo());
        assert!(completed(&t.give_up_echo()));
        assert!(!t.turn_active());
        assert!(t.give_up_echo().is_empty(), "only once");
        // The next message is a turn of its own, and ends with its result.
        t.start_turn("next");
        t.on_line(&echo("next"));
        assert!(completed(&t.on_line(RESULT)));
        // Had the echo come late after all, it starts a turn of its own.
        t.start_turn("y");
        t.on_line(&echo("y"));
        t.steer_with("late", &[]);
        t.on_line(RESULT);
        t.give_up_echo();
        let out = t.on_line(&echo("late"));
        assert!(events(&out).is_empty(), "already given up on: not ours");
    }

    /// Stopped between two parts of a turn: the first had its result.
    #[test]
    fn a_turn_stopped_while_a_message_is_on_its_way_says_what_it_used() {
        let mut t = Translator::new();
        cost_so_far(&mut t, 0.0);
        t.start_turn("x");
        t.on_line(&result(10, 900, 0.25));
        t.start_turn("y");
        t.steer_with("and this", &[]);
        t.echoes = true;
        assert!(!completed(&t.on_line(&result(10, 900, 0.75))));
        let usage = used(&t.interrupt());
        assert_eq!(cents(&usage), Some(50));
        assert_eq!(usage.whole.unwrap().cost_usd, Some(0.75));
        assert!(usage.reply.is_some() && usage.at_rates, "{:?}", usage.reply);
        // The next turn is given only its own.
        t.start_turn("z");
        t.echoes = false;
        assert_eq!(cents(&used(&t.on_line(&result(10, 900, 0.80)))), Some(5));
    }

    #[test]
    fn a_model_change_after_a_turn_starts_no_turn() {
        let mut t = Translator::new();
        t.start_turn("x");
        t.on_line(r#"{"type":"user","isReplay":true,"message":{"role":"user","content":"x"}}"#);
        assert!(completed(&t.on_line(RESULT)));
        t.set_model(Some("sonnet"));
        let out = t.on_line(r#"{"type":"user","isReplay":true,"message":{"role":"user","content":"<local-command-stdout>Set model to `sonnet (claude-sonnet-5-5)`</local-command-stdout>"}}"#);
        assert!(events(&out).is_empty());
        assert!(!t.turn_active());
        // Mid-turn, the note doesn't stand in for a message still on its way.
        t.start_turn("x");
        t.on_line(r#"{"type":"user","isReplay":true,"message":{"role":"user","content":"x"}}"#);
        t.steer_with("y", &[]);
        t.on_line(r#"{"type":"user","isReplay":true,"message":{"role":"user","content":"<local-command-stdout>Set model to `opus`</local-command-stdout>"}}"#);
        assert!(!completed(&t.on_line(RESULT)), "the steer is still to come");
    }

    #[test]
    fn subagent_items_carry_their_parent() {
        let mut t = Translator::new();
        t.start_turn("x");
        let mut agent_id = None;
        let mut child_parent = None;
        for line in include_str!("../fixtures/2.1.319-subagent.jsonl").lines() {
            for out in t.on_line(line) {
                let Out::Event(HarnessEvent::ItemStarted {
                    native_id,
                    body,
                    parent,
                }) = out
                else {
                    // Auto-allow any approval the subagent asks for.
                    continue;
                };
                if let ItemBody::ToolCall {
                    tool_kind, tool, ..
                } = &body
                {
                    if *tool_kind == ToolKind::Subagent {
                        agent_id = Some(native_id.clone());
                    } else if tool == "Bash" {
                        child_parent = parent.clone();
                    }
                }
            }
        }
        let agent_id = agent_id.expect("an Agent tool call");
        assert_eq!(child_parent.as_deref(), Some(agent_id.as_str()));
    }

    /// Claude 2.1.322, one turn: an agent launched in the background and
    /// one run in the foreground; the turn ends while the first is still
    /// at work.
    #[test]
    fn a_background_subagent_is_open_until_its_task_ends() {
        const BG: &str = "toolu_01N6B9rZJKn11tkvd9Addcev";
        const FG: &str = "toolu_01Lz95BGMi7qGwzpibw4KD9i";
        let mut t = Translator::new();
        t.start_turn("x");
        // What happened to the two calls, in order.
        let mut seen: Vec<String> = Vec::new();
        let mut waiting: Vec<Vec<String>> = Vec::new();
        for line in include_str!("../fixtures/2.1.322-background-subagent.jsonl").lines() {
            for event in events(&t.on_line(line)) {
                match event {
                    HarnessEvent::ToolOutput { native_id, result } => {
                        assert!(result.output.starts_with("Async agent launched"));
                        seen.push(format!("receipt {native_id}"));
                    }
                    HarnessEvent::ItemCompleted {
                        native_id,
                        status,
                        tool_result,
                        ..
                    } if native_id == BG || native_id == FG => {
                        assert_eq!(*status, ItemStatus::Completed);
                        // The receipt stays what the background one said.
                        assert_eq!(tool_result.is_some(), native_id == FG);
                        seen.push(format!("done {native_id}"));
                    }
                    HarnessEvent::ItemCompleted {
                        tool_result: Some(result),
                        ..
                    } if result.output == "two" => seen.push("last step".into()),
                    HarnessEvent::TurnCompleted { .. } => seen.push("turn".into()),
                    HarnessEvent::BackgroundTasks(tasks) => waiting.push(tasks.clone()),
                    _ => {}
                }
            }
        }
        assert_eq!(
            seen,
            [
                format!("receipt {BG}"),
                format!("done {FG}"),
                "turn".to_owned(),
                "last step".to_owned(),
                format!("done {BG}"),
                // Claude's own turn about what the agent found.
                "turn".to_owned(),
            ]
        );
        // The commands an agent ran and waited for were its steps, never
        // background work of their own.
        assert!(
            waiting
                .iter()
                .flatten()
                .all(|w| w == "bg sleeper" || w == "fg quick"),
            "{waiting:?}"
        );
        assert_eq!(waiting.last(), Some(&vec![]));
    }

    #[test]
    fn a_stopped_background_subagent_ends_as_stopped() {
        let mut t = Translator::new();
        t.start_turn("x");
        t.on_line(r#"{"type":"assistant","message":{"id":"m1","content":[{"type":"tool_use","id":"tu_a","name":"Agent","input":{"description":"dig","prompt":"dig","run_in_background":true}}]}}"#);
        t.on_line(r#"{"type":"system","subtype":"task_started","task_id":"t1","tool_use_id":"tu_a","description":"dig","is_backgrounded":true,"task_type":"local_agent"}"#);
        let out = t.on_line(r#"{"type":"user","message":{"role":"user","content":[{"type":"tool_result","tool_use_id":"tu_a","content":"Async agent launched successfully."}]}}"#);
        assert!(matches!(
            events(&out).as_slice(),
            [HarnessEvent::ToolOutput { native_id, .. }] if native_id == "tu_a"
        ));
        // One of its steps is running when it is stopped.
        t.on_line(r#"{"type":"assistant","parent_tool_use_id":"tu_a","message":{"id":"m2","content":[{"type":"tool_use","id":"tu_step","name":"Bash","input":{"command":"sleep 60"}}]}}"#);
        let out = t.on_line(r#"{"type":"system","subtype":"task_notification","task_id":"t1","tool_use_id":"tu_a","status":"stopped"}"#);
        let ended: Vec<(String, ItemStatus)> = events(&out)
            .into_iter()
            .filter_map(|e| match e {
                HarnessEvent::ItemCompleted {
                    native_id, status, ..
                } => Some((native_id.clone(), *status)),
                _ => None,
            })
            .collect();
        assert_eq!(
            ended,
            [
                ("tu_step".to_owned(), ItemStatus::Failed),
                ("tu_a".to_owned(), ItemStatus::Declined),
            ]
        );
        // And nothing is left to stop.
        assert!(t.stop_subagent("tu_a").is_empty());
    }

    #[test]
    fn a_background_subagents_question_outlives_the_answer() {
        let answered = |out: &[Out]| -> Vec<String> {
            let sent = out.iter().filter_map(|out| match out {
                Out::Send(v) => v.pointer("/response/request_id")?.as_str(),
                _ => None,
            });
            sent.map(str::to_owned).collect()
        };
        let asks = |id: &str, step: &str| {
            json!({"type": "control_request", "request_id": id, "request": {
                "subtype": "can_use_tool", "tool_name": "Bash", "tool_use_id": step,
                "input": {"command": "make"}}})
            .to_string()
        };
        let begin = || {
            let mut t = Translator::new();
            t.start_turn("x");
            t.on_line(r#"{"type":"assistant","message":{"id":"m1","content":[{"type":"tool_use","id":"tu_a","name":"Agent","input":{"description":"dig","prompt":"dig","run_in_background":true}},{"type":"tool_use","id":"tu_own","name":"Bash","input":{"command":"make"}}]}}"#);
            t.on_line(r#"{"type":"system","subtype":"task_started","task_id":"t1","tool_use_id":"tu_a","description":"dig","is_backgrounded":true,"task_type":"local_agent"}"#);
            t.on_line(r#"{"type":"user","message":{"role":"user","content":[{"type":"tool_result","tool_use_id":"tu_a","content":"Async agent launched successfully."}]}}"#);
            t.on_line(r#"{"type":"assistant","parent_tool_use_id":"tu_a","message":{"id":"m2","content":[{"type":"tool_use","id":"tu_step","name":"Bash","input":{"command":"make"}}]}}"#);
            t.on_line(&asks("its", "tu_step"));
            t.on_line(&asks("own", "tu_own"));
            t
        };
        let done = r#"{"type":"result","subtype":"success","is_error":false}"#;
        let failed = r#"{"type":"result","subtype":"error_during_execution","is_error":true}"#;

        let mut t = begin();
        assert_eq!(answered(&t.on_line(done)), ["own"]);
        // Its end takes what it asked along.
        let ends = r#"{"type":"system","subtype":"task_notification","task_id":"t1","tool_use_id":"tu_a","status":"stopped"}"#;
        assert_eq!(answered(&t.on_line(ends)), ["its"]);
        assert_eq!(answered(&begin().on_line(failed)), ["its", "own"]);
        let mut t = begin();
        t.interrupt();
        assert_eq!(answered(&t.on_line(done)), ["its", "own"]);
    }

    #[test]
    fn a_stopped_subagent_sent_a_message_is_working_again() {
        // Recorded: an Agent call in the background, stopped (`TaskStop`),
        // then sent a message (`SendMessage`). Claude starts the same task
        // again but names the SendMessage call as its tool call, and ends
        // it under that one too.
        let (mut t, out) = replay(include_str!("../fixtures/2.1.323-resumed-subagent.jsonl"));
        let agent = "toolu_01GcyprnU6c1w3Ssaqozwyu7";
        let mut status = None;
        let mut sequence = Vec::new();
        for e in events(&out) {
            match e {
                HarnessEvent::ItemCompleted {
                    native_id,
                    status: s,
                    ..
                } if native_id == agent => {
                    status = Some(*s);
                    sequence.push(format!("{s:?}"));
                }
                HarnessEvent::ItemReopened { native_id } if native_id == agent => {
                    status = None;
                    sequence.push("reopened".into());
                }
                _ => {}
            }
        }
        assert_eq!(sequence, ["Declined", "reopened", "Completed"]);
        assert_eq!(status, Some(ItemStatus::Completed));
        assert!(t.stop_subagent(agent).is_empty(), "nothing left to stop");
    }

    #[test]
    fn a_resumed_subagent_can_be_stopped_from_its_item() {
        let mut t = Translator::new();
        t.start_turn("x");
        t.on_line(r#"{"type":"assistant","message":{"id":"m1","content":[{"type":"tool_use","id":"tu_a","name":"Agent","input":{"description":"dig","prompt":"dig","run_in_background":true}}]}}"#);
        t.on_line(r#"{"type":"system","subtype":"task_started","task_id":"t1","tool_use_id":"tu_a","description":"dig","is_backgrounded":true,"task_type":"local_agent"}"#);
        t.on_line(r#"{"type":"user","message":{"role":"user","content":[{"type":"tool_result","tool_use_id":"tu_a","content":"Async agent launched successfully."}]}}"#);
        t.on_line(r#"{"type":"system","subtype":"task_notification","task_id":"t1","tool_use_id":"tu_a","status":"completed"}"#);
        // Sent a message after it finished: it works again.
        t.on_line(r#"{"type":"assistant","message":{"id":"m2","content":[{"type":"tool_use","id":"tu_send","name":"SendMessage","input":{"to":"t1","message":"more"}}]}}"#);
        let out = t.on_line(r#"{"type":"system","subtype":"task_started","task_id":"t1","tool_use_id":"tu_send","description":"dig","is_backgrounded":true,"task_type":"local_agent"}"#);
        assert!(
            events(&out).iter().any(
                |e| matches!(e, HarnessEvent::ItemReopened { native_id } if native_id == "tu_a")
            )
        );
        let stop = t.stop_subagent("tu_a");
        let [Out::Send(stop)] = stop.as_slice() else {
            panic!("its item stops it");
        };
        assert_eq!(stop["request"]["task_id"], "t1");
        assert!(t.stop_subagent("tu_send").is_empty());
    }

    #[test]
    fn initialize_response_lists_commands() {
        let mut t = Translator::new();
        let out = t.on_line(r#"{"type":"control_response","response":{"subtype":"success","request_id":"loft_1","response":{"commands":[{"name":"compact","description":"Free up context","argumentHint":"<instructions>","builtin":true},{"name":"pdf","description":"Work with PDFs"}]}}}"#);
        let [Out::Event(HarnessEvent::CommandsAvailable(cmds))] = out.as_slice() else {
            panic!("expected the commands");
        };
        assert_eq!(cmds.len(), 2);
        assert_eq!(cmds[0].name, "compact");
        assert_eq!(cmds[0].argument_hint, "<instructions>");
        assert!(cmds[0].builtin && !cmds[1].builtin);
    }

    #[test]
    fn stopping_a_subagent_sends_stop_task() {
        let mut t = Translator::new();
        assert!(t.stop_subagent("toolu_1").is_empty());
        t.on_line(
            r#"{"type":"system","subtype":"task_started","task_id":"t9","tool_use_id":"toolu_1"}"#,
        );
        let out = t.stop_subagent("toolu_1");
        let [Out::Send(v)] = out.as_slice() else {
            panic!("expected one control request");
        };
        assert_eq!(v["request"]["subtype"], "stop_task");
        assert_eq!(v["request"]["task_id"], "t9");
    }

    #[test]
    fn compacting_shows_while_it_runs_and_says_what_it_saved() {
        let mut t = Translator::new();
        let out =
            t.on_line(r#"{"type":"system","subtype":"status","status":"compacting","uuid":"u1"}"#);
        let [
            HarnessEvent::ItemStarted {
                native_id, body, ..
            },
        ] = events(&out).as_slice()
        else {
            panic!("expected a line for it: {out:?}");
        };
        assert_eq!(native_id, "compact:u1");
        assert!(matches!(body, ItemBody::Notice { text, .. } if text.starts_with("Compacting")));
        let out = t.on_line(
            r#"{"type":"system","subtype":"status","status":null,"compact_result":"success"}"#,
        );
        assert!(events(&out).is_empty());
        // What Claude says is left counts the messages alone: ask it for
        // the whole context instead.
        let out = t.on_line(
            r#"{"type":"system","subtype":"compact_boundary","compact_metadata":{"trigger":"manual","pre_tokens":152340,"post_tokens":6684}}"#,
        );
        assert!(events(&out).is_empty());
        let asked = sent(&out);
        assert_eq!(asked["request"]["subtype"], "get_context_usage");
        // The turn's end waits for the answer.
        assert!(events(&t.on_line(RESULT)).is_empty());
        assert!(t.holding_result());
        let out = t.on_line(&format!(
            r#"{{"type":"control_response","response":{{"subtype":"success","request_id":{},"response":{{"totalTokens":31250,"maxTokens":200000}}}}}}"#,
            asked["request_id"]
        ));
        let [
            HarnessEvent::ItemCompleted {
                native_id,
                body: Some(ItemBody::Notice { text, .. }),
                status: ItemStatus::Completed,
                ..
            },
            HarnessEvent::ContextUsed(context),
            HarnessEvent::TurnCompleted { .. },
        ] = events(&out).as_slice()
        else {
            panic!("expected the line to finish and the context to shrink: {out:?}");
        };
        assert!(!t.holding_result());
        assert_eq!(native_id, "compact:u1");
        assert_eq!(text, "Conversation compacted: 152K → 31K tokens");
        assert_eq!((context.tokens, context.window), (31250, Some(200000)));

        // One that fails says why, in the same line.
        t.on_line(r#"{"type":"system","subtype":"status","status":"compacting","uuid":"u2"}"#);
        let out = t.on_line(
            r#"{"type":"system","subtype":"status","status":null,"compact_result":"failed","compact_error":"Not enough messages to compact."}"#,
        );
        assert!(
            matches!(events(&out).as_slice(), [HarnessEvent::ItemCompleted {
            body: Some(ItemBody::Notice { level: NoticeLevel::Warning, text }),
            status: ItemStatus::Failed,
            ..
        }] if text == "Compacting failed: Not enough messages to compact.")
        );
    }

    #[test]
    fn open_tasks_are_reported_until_they_finish() {
        let mut t = Translator::new();
        let started = |id: &str, what: &str| {
            format!(
                r#"{{"type":"system","subtype":"task_started","task_id":"{id}","tool_use_id":"tu_{id}","description":"{what}","is_backgrounded":true}}"#
            )
        };
        let out = t.on_line(&started("a", "sleep 30"));
        assert!(matches!(events(&out).as_slice(),
            [HarnessEvent::BackgroundTasks(v)] if v == &vec!["sleep 30".to_owned()]));
        t.on_line(&started("b", "Review the parser"));
        let out = t.on_line(
            r#"{"type":"system","subtype":"task_notification","task_id":"a","status":"completed"}"#,
        );
        assert!(matches!(events(&out).as_slice(),
            [HarnessEvent::BackgroundTasks(v)] if v == &vec!["Review the parser".to_owned()]));
        // A repeat notice changes nothing.
        let out = t.on_line(
            r#"{"type":"system","subtype":"task_notification","task_id":"a","status":"completed"}"#,
        );
        assert!(events(&out).is_empty());
        let out = t.on_line(
            r#"{"type":"system","subtype":"task_notification","task_id":"b","status":"stopped"}"#,
        );
        assert!(matches!(events(&out).as_slice(),
            [HarnessEvent::BackgroundTasks(v)] if v.is_empty()));
    }

    fn sent(out: &[Out]) -> Value {
        out.iter()
            .find_map(|o| match o {
                Out::Send(v) => Some(v.clone()),
                _ => None,
            })
            .expect("a line to Claude")
    }

    #[test]
    fn ask_user_question_opens_a_question_and_sends_answers_back() {
        let mut t = Translator::new();
        let out = t.on_line(
            r#"{"type":"control_request","request_id":"q1","request":{"subtype":"can_use_tool","tool_name":"AskUserQuestion","tool_use_id":"tu1","input":{"questions":[{"question":"Which DB?","header":"DB","multiSelect":false,"options":[{"label":"SQLite","description":"a file"},{"label":"Postgres","description":"a server"}]},{"question":"Extras?","header":"Extras","multiSelect":true,"options":[{"label":"Tests","description":""},{"label":"Docs","description":""}]}]}}}"#,
        );
        let [HarnessEvent::RequestOpened { kind, detail, .. }] = events(&out).as_slice() else {
            panic!("expected a request: {out:?}");
        };
        assert_eq!(*kind, RequestKind::Question);
        let qs: Vec<Question> = serde_json::from_value(detail["questions"].clone()).unwrap();
        assert_eq!(qs.len(), 2);
        assert_eq!(qs[0].id, "Which DB?");
        assert_eq!(qs[0].options[1].label, "Postgres");
        assert!(qs[1].multi_select && qs[1].allow_other);

        let reply = RequestReply {
            answers: vec![
                loft_protocol::QuestionAnswer {
                    id: "Which DB?".into(),
                    answers: vec!["SQLite".into()],
                },
                loft_protocol::QuestionAnswer {
                    id: "Extras?".into(),
                    answers: vec!["Tests".into(), "lint".into()],
                },
            ],
            message: None,
        };
        let v = sent(&t.respond("q1#1", DecisionKind::AllowOnce, Some(reply)));
        let r = &v["response"]["response"];
        assert_eq!(r["behavior"], "allow");
        assert_eq!(r["updatedInput"]["answers"]["Which DB?"], "SQLite");
        assert_eq!(r["updatedInput"]["answers"]["Extras?"], "Tests, lint");
        assert_eq!(r["updatedInput"]["questions"][0]["header"], "DB");
    }

    fn asks(id: &str, tool: &str, input: Value) -> String {
        json!({"type": "control_request", "request_id": id, "request": {
            "subtype": "can_use_tool", "tool_name": tool, "tool_use_id": id,
            "display_name": tool, "description": "List the files", "input": input}})
        .to_string()
    }

    #[test]
    fn every_step_claude_asks_about_waits_for_the_person() {
        let tools = [
            "Bash",
            "Read",
            "Grep",
            "Glob",
            "Edit",
            "WebFetch",
            "Task",
            "mcp__agentloft__list_threads",
            "TodoWrite",
            "Something new",
            "",
        ];
        let modes = [
            None,
            Some(PermissionMode::ReadOnly),
            Some(PermissionMode::AskAll),
            Some(PermissionMode::AcceptEdits),
            Some(PermissionMode::Auto),
            Some(PermissionMode::FullAccess),
        ];
        let mut n = 0;
        for (tool, mode) in tools.iter().flat_map(|t| modes.map(|m| (*t, m))) {
            n += 1;
            let mut t = Translator::new();
            t.set_mode(mode, None);
            // Outside a turn and for a subagent, too.
            if n % 2 == 0 {
                t.start_turn("go");
            }
            let id = format!("r{n}");
            let mut request: Value =
                serde_json::from_str(&asks(&id, tool, json!({"command": "touch x"}))).unwrap();
            if n % 3 == 0 {
                request["request"]["agent_id"] = json!("a1");
            }
            let out = t.on_value(&request);
            let [Out::Event(HarnessEvent::RequestOpened { native_id, .. })] = out.as_slice() else {
                panic!("{tool}: {out:?}")
            };
            let v = sent(&t.respond(native_id, DecisionKind::Deny, None));
            assert_eq!(v["response"]["request_id"], id.as_str());
            assert_eq!(v["response"]["response"]["behavior"], "deny");
        }
    }

    #[test]
    fn a_yes_covers_what_the_card_says() {
        let mut t = Translator::new();
        t.start_turn("go");
        let rule = |behavior: &str, tool: &str, content: Value| {
            json!({"type": "addRules", "behavior": behavior, "destination": "localSettings",
                   "rules": [{"toolName": tool, "ruleContent": content}]})
        };
        let mut request: Value =
            serde_json::from_str(&asks("a", "Bash", json!({"command": "npm test"}))).unwrap();
        request["request"]["permission_suggestions"] = json!([
            rule("allow", "Bash", json!("npm:*")),
            rule("allow", "Read", Value::Null),
            rule("ask", "Edit", Value::Null),
            {"type": "setMode", "mode": "acceptEdits", "destination": "session"},
        ]);
        let open = |t: &mut Translator| match events(&t.on_value(&request)).as_slice() {
            [
                HarnessEvent::RequestOpened {
                    native_id, detail, ..
                },
            ] => (native_id.clone(), detail["covers"].clone()),
            other => panic!("{other:?}"),
        };
        let (id, covers) = open(&mut t);
        assert_eq!(
            covers,
            "every command that starts with “npm”, every use of Read"
        );
        // Once is once.
        let v = sent(&t.respond(&id, DecisionKind::AllowOnce, None));
        assert!(
            v["response"]["response"]
                .get("updatedPermissions")
                .is_none()
        );
        let (id, _) = open(&mut t);
        let v = sent(&t.respond(&id, DecisionKind::AllowSession, None));
        let rules = v["response"]["response"]["updatedPermissions"].clone();
        assert_eq!(rules.as_array().unwrap().len(), 2);
        for rule in rules.as_array().unwrap() {
            assert_eq!(rule["behavior"], "allow");
            assert_eq!(rule["destination"], "session");
        }
        // Asked again, the person answers again.
        open(&mut t);
    }

    #[test]
    fn a_request_nobody_answers_any_more_is_closed() {
        let mut t = Translator::new();
        t.start_turn("go");
        let closed = |out: &[Out], id: &str| {
            events(out).iter().any(
                |e| matches!(e, HarnessEvent::RequestResolved { native_id } if native_id == id),
            )
        };
        // Claude takes one back.
        t.on_line(&asks("a", "Bash", json!({"command": "ls"})));
        let out = t.on_line(r#"{"type":"control_cancel_request","request_id":"a"}"#);
        assert!(closed(&out, "a#1"));
        assert!(t.respond("a#1", DecisionKind::AllowOnce, None).is_empty());
        let unknown = r#"{"type":"control_cancel_request","request_id":"z"}"#;
        assert!(t.on_line(unknown).is_empty());
        // The turn ends: who still waits hears no.
        t.on_line(&asks("b", "Bash", json!({"command": "ls"})));
        let out = t.on_line(r#"{"type":"result","subtype":"success","is_error":false}"#);
        assert!(closed(&out, "b#2"));
        let v = sent(&out);
        assert_eq!(v["response"]["request_id"], "b");
        assert_eq!(v["response"]["response"]["behavior"], "deny");
        assert!(t.respond("b#2", DecisionKind::AllowOnce, None).is_empty());
        // Stopped while Claude has nothing to do: no result says so.
        t.start_turn("go");
        t.on_line(&asks("c", "Bash", json!({"command": "ls"})));
        t.awaiting_echo = true;
        let out = t.interrupt();
        assert!(closed(&out, "c#3") && completed(&out));
        assert!(out.iter().any(|o| matches!(o, Out::Send(v)
            if v["response"]["request_id"] == "c" && v["response"]["response"]["behavior"] == "deny")));
        // What names no tool and says nothing can't be asked about.
        let blank = r#"{"type":"control_request","request_id":"d","request":{"subtype":"can_use_tool","input":{"a":""}}}"#;
        let out = t.on_line(blank);
        assert_eq!(sent(&out)["response"]["response"]["behavior"], "deny");
        assert!(matches!(
            events(&out).as_slice(),
            [HarnessEvent::Notice { .. }]
        ));
    }

    #[test]
    fn a_card_says_what_runs_not_what_the_agent_calls_it() {
        let mut t = Translator::new();
        t.start_turn("go");
        let title = |out: Vec<Out>| match events(&out).as_slice() {
            [HarnessEvent::RequestOpened { title, .. }] => title.clone(),
            other => panic!("{other:?}"),
        };
        let out = t.on_line(&asks("a", "Bash", json!({"command": "rm -rf x"})));
        assert_eq!(title(out), "Bash: rm -rf x");
        let out = t.on_line(&asks("b", "mcp__files__list", json!({"a": 1})));
        assert_eq!(title(out), "mcp__files__list: List the files");
    }

    #[test]
    fn an_answer_reaches_only_the_request_it_was_given_to() {
        let mut t = Translator::new();
        t.start_turn("go");
        let open = |t: &mut Translator, id: &str, command: &str| {
            let out = t.on_line(&asks(id, "Bash", json!({"command": command})));
            match events(&out).as_slice() {
                [HarnessEvent::RequestOpened { native_id, .. }] => native_id.clone(),
                other => panic!("{other:?}"),
            }
        };
        let first = open(&mut t, "a", "ls");
        t.respond(&first, DecisionKind::Deny, None);
        let second = open(&mut t, "a", "rm x");
        assert!(t.respond(&first, DecisionKind::AllowOnce, None).is_empty());
        // Two open ones with the same id: neither goes ahead.
        let out = t.on_line(&asks("a", "Bash", json!({"command": "rm y"})));
        assert_eq!(sent(&out)["response"]["response"]["behavior"], "deny");
        assert!(
            matches!(events(&out).as_slice(), [HarnessEvent::RequestResolved { native_id }] if *native_id == second)
        );
        assert!(t.respond(&second, DecisionKind::AllowOnce, None).is_empty());
    }

    #[test]
    fn exit_plan_mode_opens_a_plan() {
        let open = |t: &mut Translator| {
            t.on_line(
                r#"{"type":"control_request","request_id":"p1","request":{"subtype":"can_use_tool","tool_name":"ExitPlanMode","tool_use_id":"tu2","input":{"plan":"1. Do it"}}}"#,
            )
        };
        let mut t = Translator::new();
        let out = open(&mut t);
        let [HarnessEvent::RequestOpened { kind, detail, .. }] = events(&out).as_slice() else {
            panic!("expected a request: {out:?}");
        };
        assert_eq!(*kind, RequestKind::Plan);
        assert_eq!(detail["plan"], "1. Do it");
        // Approve and accept edits: leaves plan mode for acceptEdits.
        let v = sent(&t.respond("p1#1", DecisionKind::AllowSession, None));
        let r = &v["response"]["response"];
        assert_eq!(r["behavior"], "allow");
        assert_eq!(r["updatedPermissions"][0]["mode"], "acceptEdits");
        // Keep planning: the feedback goes back with the denial.
        open(&mut t);
        let reply = RequestReply {
            answers: vec![],
            message: Some("Use Postgres".into()),
        };
        let v = sent(&t.respond("p1#2", DecisionKind::Deny, Some(reply)));
        let r = &v["response"]["response"];
        assert_eq!(r["behavior"], "deny");
        assert!(r["message"].as_str().unwrap().contains("Use Postgres"));
        assert!(r.get("interrupt").is_none());
    }

    #[test]
    fn interrupt_marks_turn_interrupted() {
        let mut t = Translator::new();
        t.start_turn("x");
        assert_eq!(t.interrupt().len(), 1);
        let out =
            t.on_line(r#"{"type":"result","subtype":"error_during_execution","is_error":true}"#);
        assert!(matches!(
            events(&out).last().unwrap(),
            HarnessEvent::TurnCompleted {
                status: TurnStatus::Interrupted,
                error: None,
                ..
            }
        ));
    }

    #[test]
    fn unknown_control_request_gets_error_reply() {
        let mut t = Translator::new();
        let out = t.on_line(
            r#"{"type":"control_request","request_id":"r1","request":{"subtype":"hook_callback"}}"#,
        );
        assert!(matches!(&out[0], Out::Send(v) if v["response"]["subtype"] == "error"));
    }

    #[test]
    fn tool_titles() {
        assert_eq!(tool_title("Bash", &json!({"command": "ls -la"})), "ls -la");
        assert_eq!(tool_title("Edit", &json!({"file_path": "/a.rs"})), "/a.rs");
        assert_eq!(tool_title("Weird", &json!({})), "Weird");
    }
}
