// Changed for Aere Agents.
//! Pure translation between `codex app-server` JSON-RPC (JSONL, no
//! `jsonrpc` field) and canonical harness events. No I/O, so recorded
//! sessions in `fixtures/` replay in tests.

mod earlier;
pub use earlier::said_in;

use crate::held::{MAX_REVIEW, Step, held, is_refusal};
use loft_harness::counts::Counts;
use loft_harness::{
    Asked, Given, HandoffContext, HandoffRole, HarnessEvent, ToolResult, given, says_nothing,
};
use loft_protocol::command_text::clean_display;
use loft_protocol::{
    ChatCount, ContextUse, DecisionKind, DeltaChannel, ItemBody, ItemStatus, NoticeLevel,
    PermissionMode, Question, QuestionOption, RequestKind, RequestReply, ToolKind, TurnStatus,
    Usage,
};
use serde_json::{Value, json};
use std::collections::{BTreeSet, HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::time::Duration;

#[derive(Debug, Clone)]
pub enum Out {
    Event(HarnessEvent),
    Send(Value),
    /// The answer to a query started with [`Translator::query`].
    Reply {
        query: u64,
        result: Result<Value, String>,
    },
}

/// A mode Codex was told: its level, and the profile it is.
type Mode = (Option<PermissionMode>, Option<String>);

/// A command of the running turn that hasn't been said to have ended.
#[derive(Debug, Default)]
struct OpenCommand {
    /// It ran: Codex named its process or listed it, it wrote something, or
    /// the question about it was answered.
    ran: bool,
    /// Our name for the question about it, while that is open.
    asked: Option<String>,
    /// Codex has gone on to something else since.
    passed: bool,
    /// The last look didn't find it.
    missed: bool,
}

/// How soon Codex is asked whether a command it has passed still runs. Each
/// look that finds it is followed by one twice as late.
const FIRST_LOOK: Duration = Duration::from_millis(if cfg!(test) { 50 } else { 5000 });
const LAST_LOOK: Duration = Duration::from_secs(60);
/// The same for commands left running, once the turn is over: their end is
/// said, but should it be lost, the agent would never rest.
const LEFT_RUNNING_LOOK: Duration = Duration::from_secs(600);
/// More are never open at once: their ends were lost.
const MAX_OPEN: usize = 1000;

#[derive(Debug, Clone, PartialEq, Eq)]
enum Pending {
    Initialize,
    ThreadStart,
    ThreadResume,
    ThreadFork,
    /// Injecting historical cross-harness context (`thread/inject_items`)
    /// ahead of `turn/start`. Falls back to `inline` on `-32601`.
    InjectItems {
        text: String,
        images: Vec<String>,
        inline: String,
    },
    TurnStart,
    /// The skills Codex has (`skills/list`).
    Skills,
    /// The account it works with (`account/read`).
    Account,
    /// `/goal <objective>`: Codex starts working toward it by itself.
    GoalStart,
    /// The model, effort and mode, ahead of a request that starts work.
    Settings(Option<Held>),
    /// What Codex runs with by itself, for a pick that was taken back; the
    /// request waits for it. Asked with a thread of its own that is never
    /// used.
    Defaults(Option<Held>),
    /// Letting go of that thread.
    LetGo,
    /// The project's skills, before the conversation opens.
    GiveSkills,
    /// The person's settings (`config/read`), before the conversation opens.
    OwnConfig,
    /// Those once more, as Codex didn't take the profile in them: its name,
    /// why not, and the request that waits.
    OwnAgain(String, String, Option<Held>),
    /// `close_first`, with the profile, ahead of the `Settings` with the next
    /// id.
    Closes(String),
    /// What the person allowed after its reviewer refused it.
    AllowHeld,
    /// Aere's own words beside a message.
    Beside,
    /// The commands Codex left running; an older Codex can't say.
    Terminals,
    /// `/goal`: show the goal that comes back.
    GoalShow,
    /// `/goal pause|resume|clear`: say this once it's done.
    GoalSay(&'static str),
    /// A message for the running turn (`turn/steer`); if the turn has
    /// ended meanwhile, it starts the next one.
    Steer(String, Vec<String>),
    /// One part of a status query.
    Query {
        query: u64,
        part: QueryPart,
    },
    Other,
}

/// A message on its way to Codex.
#[derive(Debug, Default)]
pub struct Message {
    pub text: String,
    /// Files, sent as `localImage`.
    pub images: Vec<String>,
    /// `TurnInput::allowed`.
    pub allowed: Vec<Value>,
    /// `TurnInput::beside`.
    pub beside: Option<String>,
}

impl Message {
    fn of(text: &str, images: &[String]) -> Message {
        Message {
            text: text.to_owned(),
            images: images.to_vec(),
            allowed: Vec::new(),
            beside: None,
        }
    }
}

const GOAL_RESUMED: &str = "Goal resumed: Codex picks it back up.";

/// Codex's settings have profiles, and don't say which one is the usual: none
/// closes anything.
const NO_USUAL_PROFILE: &str = "does not set `default_permissions`";

/// A request that starts work and waits for something: its kind, method and
/// params.
type Held = Box<(Pending, &'static str, Value)>;

/// What the person's settings say of this folder, as far as something of ours
/// would otherwise take its place.
#[derive(Debug, Default)]
struct OwnConfig {
    /// If not, nothing is said in the place of their instructions.
    is_read: bool,
    /// `developer_instructions`.
    words: Option<String>,
    /// `default_permissions`, unless it is one of Codex's own modes.
    profile: Option<String>,
    /// `[sandbox_workspace_write]`, by the names a turn has for it.
    folder: serde_json::Map<String, Value>,
    /// The names in `[mcp_servers]` and `[plugins]` of their own file.
    tables: HashMap<&'static str, BTreeSet<String>>,
    /// `[[skills.config]]`
    skills: Vec<Value>,
    /// What this process was started with (`-c`): ours, the project's tools
    /// and what the person says there. `None`: it doesn't tell them apart.
    started_with: Option<Value>,
}

impl OwnConfig {
    /// What `config/read` answered.
    fn of(said: &Value) -> OwnConfig {
        let config = &said["config"];
        let layers = said["layers"].as_array();
        let of_layer = |kind: &'static str, table: &'static str| {
            let layers = layers.into_iter().flatten();
            let its = layers.filter(move |layer| layer["name"]["type"] == kind);
            let its = its.filter_map(move |layer| layer["config"][table].as_object());
            its.flatten()
        };
        let started = |table: &'static str| {
            let all = of_layer("sessionFlags", table);
            let all = all.map(|(name, value)| (name.clone(), value.clone()));
            (table.to_owned(), Value::Object(all.collect()))
        };
        let names_in = |table: &'static str| {
            let names = of_layer("user", table).map(|(name, _)| name.clone());
            (table, names.collect())
        };
        let said = |key: &str| config[key].as_str().filter(|text| !text.trim().is_empty());
        let names = said("default_permissions");
        // Codex leaves the table out once a profile is named.
        let table = config["sandbox_workspace_write"].as_object();
        let table = table.filter(|_| names.is_none()).into_iter().flatten();
        OwnConfig {
            is_read: true,
            words: said("developer_instructions").map(str::to_owned),
            profile: names.filter(|id| !is_codexs(id)).map(str::to_owned),
            folder: table
                .filter(|(key, value)| !value.is_null() && *key != "type")
                .map(|(key, value)| (camel(key), value.clone()))
                .collect(),
            tables: ["mcp_servers", "plugins"].map(names_in).into(),
            skills: (config["skills"]["config"].as_array())
                .cloned()
                .unwrap_or_default(),
            started_with: layers.map(|_| {
                Value::Object(
                    ["mcp_servers", "plugins", "apps"]
                        .map(started)
                        .into_iter()
                        .collect(),
                )
            }),
        }
    }
}

/// What `config/read` answered, if there are settings in it.
fn config_in(answer: &Value) -> Option<&Value> {
    let said = answer.get("result")?;
    said.get("config").map(|_| said)
}

/// `network_access` → `networkAccess`.
fn camel(key: &str) -> String {
    let mut parts = key.split('_');
    let first = parts.next().unwrap_or_default().to_owned();
    parts.fold(first, |mut name, part| {
        let mut letters = part.chars();
        name.extend(letters.next().map(|c| c.to_ascii_uppercase()));
        name + letters.as_str()
    })
}

/// The model, effort and mode (and Codex's own id for it) as picked.
type Picks = (
    Option<String>,
    Option<String>,
    Option<PermissionMode>,
    Option<String>,
);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QueryPart {
    Account,
    RateLimits,
    Usage,
}

impl QueryPart {
    const ALL: &[QueryPart] = &[QueryPart::Account, QueryPart::RateLimits, QueryPart::Usage];

    fn key(self) -> &'static str {
        match self {
            QueryPart::Account => "account",
            QueryPart::RateLimits => "rateLimits",
            QueryPart::Usage => "usage",
        }
    }

    fn method(self) -> &'static str {
        match self {
            QueryPart::Account => "account/read",
            QueryPart::RateLimits => "account/rateLimits/read",
            QueryPart::Usage => "account/usage/read",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ApprovalKind {
    /// `item/commandExecution|fileChange/requestApproval` → `{decision}`.
    Decision,
    /// `item/permissions/requestApproval` → `{permissions, scope}`.
    Permissions,
    /// MCP tool call via `mcpServer/elicitation/request` → `{action}`.
    McpTool,
    /// Questions via `item/tool/requestUserInput` → `{answers}`.
    UserInput,
}

#[derive(Debug, Clone)]
struct OpenApproval {
    kind: ApprovalKind,
    /// The server's JSON-RPC id, echoed back verbatim.
    rpc_id: Value,
    available: Vec<Value>,
    /// True when the server sent a non-empty `availableDecisions` list, so
    /// filtering everything out fails closed (decline-only) instead of
    /// falling back to unrestricted defaults.
    had_raw_available: bool,
    /// True for `item/commandExecution/requestApproval` with `kind == "humanCommand"`,
    /// which must never offer `AllowSession` or send `acceptForSession`.
    is_human_command: bool,
    command: Option<Vec<String>>,
    /// Sanitized `RequestPermissionProfile` for `item/permissions/requestApproval`.
    granted_permissions: Option<Value>,
    /// True when the grant profile exceeded display bounds (decline-only).
    permissions_cut: bool,
}

/// Upper bound on non-reject options built from Codex's `availableDecisions`
/// (reject options `decline` and `cancel` are always preserved).
pub const MAX_APPROVAL_DECISIONS: usize = 16;
/// Matches the permission card's visible button title limit so remembered
/// amendment rules are never truncated (#2399).
pub const MAX_AMENDMENT_LABEL_CHARS: usize = 90;
/// Maximum formatted grant profile characters shown before falling back to
/// decline-only.
pub const MAX_GRANT_LINES_CHARS: usize = 16_000;
const MAX_GRANT_JSON_BYTES: usize = 64_000;
const MAX_SERVICE_TIERS: usize = 64;
const DEFAULT_SERVICE_TIER: &str = "default";

#[derive(Debug, Default)]
pub struct Translator {
    next_id: u64,
    pending: HashMap<u64, Pending>,
    /// Session settings applied at thread start / per turn.
    pub cwd: String,
    pub model: Option<String>,
    /// Where the thread's models come from, as Codex names it.
    provider: Option<String>,
    /// Reasoning effort, sent with every `turn/start`.
    pub effort: Option<String>,
    /// Selected service tier ("Speed"); `None` keeps Codex's own config default.
    pub service_tier: Option<String>,
    /// The person explicitly picked a speed tier.
    service_tier_picked: bool,
    /// A non-default service tier is active on the thread.
    service_tier_sent: bool,
    /// Set when switching to a model that lacks a previously sent sticky tier.
    service_tier_needs_reset: bool,
    pub mode: Option<PermissionMode>,
    /// The picked mode by Codex's own id, a permission profile.
    pub mode_id: Option<String>,
    /// The mode the running turn is in: more than one where Codex may not
    /// have taken the last one yet when it began the turn.
    turn_modes: Vec<Mode>,
    /// The mode Codex took last, and those it was sent since, by the request
    /// that has each.
    codex_modes: Vec<(u64, Mode)>,
    /// The conversation is opened again, with the sandbox for the picked
    /// profile's level in place of that: Codex wouldn't open it with it.
    without_profile: bool,
    /// The conversation couldn't be started: the next message tries again.
    not_opened: bool,
    /// Codex may still have a model, an effort or a mode of ours though none
    /// is picked any more: it keeps the last one, also over a resume.
    left_model: bool,
    left_effort: bool,
    pub left_mode: bool,
    /// What it was last told for the turns to come.
    told: Option<Picks>,
    /// What was last picked and said for the goal it is at, taken or not: a
    /// pick is said once.
    told_goal: Option<Picks>,
    /// What it runs with by itself in this folder (a `thread/start` answer).
    defaults: Option<Value>,
    /// The thread was opened with nothing picked: its answer says that.
    plain_start: bool,
    /// Threads opened only to ask.
    asides: HashSet<String>,
    resume: Option<String>,
    thread_id: Option<String>,
    turn_id: Option<String>,
    /// Prompts queued until the thread exists.
    queued: VecDeque<(Message, Option<HandoffContext>)>,
    approvals: Asked<OpenApproval>,
    /// The file changes under way, by thread and item: a request about one
    /// names only the item.
    changes: HashMap<(String, String), Vec<Value>>,
    /// What the MCP tools under way were sent, and the commands under way, in
    /// the same way.
    sent: HashMap<(String, String), Value>,
    /// Refusals of Codex's reviewer that the person allowed: said ahead of
    /// the next message, in this conversation only.
    allowed: Vec<Value>,
    /// `TurnInput::beside`, for the next message that is no command.
    beside: Option<String>,
    /// The thread's tokens as Codex last counted them, and as they were when
    /// the running turn began (`None`: it hadn't said). What they gained since
    /// is the turn's.
    counted: Option<Counts>,
    counted_before: Option<Counts>,
    /// Codex began the thread for us, so its count began at nothing.
    is_new: bool,
    interrupted: bool,
    /// Stop was pressed before our turn had an id: it goes out once it has.
    stop_asked: bool,
    /// The plan's limits as Codex last reported them
    /// (`account/rateLimits/updated`).
    rate_limits: Option<Value>,
    /// The compaction under way (its item id), shown as "Compacting…".
    compacting: Option<String>,
    /// Open the session as a native fork of this Codex thread.
    pub fork_from: Option<String>,
    /// With `fork_from`: the last turn to keep (`lastTurnId`).
    pub fork_at: Option<String>,
    /// Said next to Codex's own instructions (`developerInstructions`), with
    /// the project's (`given`) and those of the user's config, whose place
    /// they take. `None`: nothing is.
    pub standing_note: Option<String>,
    /// What the person gave the project.
    pub given: Given,
    gave_skills: bool,
    /// The person's settings, once they were asked for.
    own: Option<OwnConfig>,
    /// What the person's profile closes (`deny`) is closed in this
    /// conversation: Codex keeps that under a sandbox or another profile, but
    /// not when it is opened with one, nor over full access (0.180.0).
    is_closed: bool,
    /// The profile Codex didn't take: the person may have renamed theirs.
    refused: Option<String>,
    /// The turn on its way, for when their settings ask for more than their
    /// organization allows.
    on_its_way: Option<Value>,
    /// The server answered `initialize` (other requests may go out).
    ready: bool,
    /// Status queries: the parts each wants and those that came so far, and
    /// those asked before `ready`.
    queries: HashMap<u64, (&'static [QueryPart], serde_json::Map<String, Value>)>,
    deferred: Vec<u64>,
    next_query: u64,
    /// The thread's latest `tokenUsage` (totals and the context window).
    token_usage: Option<Value>,
    /// Skills by name → their SKILL.md (sent with a `$name` mention).
    skills: Vec<(String, String)>,
    /// We asked for a turn and its `turn/started` hasn't come yet (any other
    /// `turn/started` is Codex starting one itself, e.g. to pursue a goal).
    own_turn_pending: bool,
    /// Messages for our turn that came before Codex told us its id; they
    /// go out as `turn/steer` once it does.
    steer_backlog: Vec<Message>,
    /// Codex works toward a goal, one turn after the other.
    goal_active: bool,
    /// Commands Codex left running (its background terminals).
    terminals: bool,
    commands: HashMap<String, OpenCommand>,
    look_in: Duration,
    /// The request that looks for them.
    look: Option<u64>,
    /// The last `Holds` said.
    holds: bool,
    next_note: u64,
    /// Codex's own subagents (collab `spawnAgent`): their thread → the
    /// spawn call's item, whose card shows them and holds their steps.
    agents: HashMap<String, String>,
    /// What each spawn card is called (by item id), for wait/message rows.
    spawn_titles: HashMap<String, String>,
    /// Spawn cards still running: item id → the agent's latest reply.
    open_spawns: HashMap<String, String>,
    /// Spawns whose agent thread hasn't been seen yet, oldest first.
    unclaimed: VecDeque<String>,
}

/// `(name, path, description)` of the enabled skills in a `skills/list`
/// result.
pub fn skills_from(result: &Value) -> Vec<(String, String, String)> {
    let mut list: Vec<(String, String, String)> = Vec::new();
    for entry in result
        .get("data")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        for s in entry
            .get("skills")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            if s.get("enabled").and_then(Value::as_bool) == Some(false) {
                continue;
            }
            let (Some(name), Some(path)) = (
                s.get("name").and_then(Value::as_str),
                s.get("path").and_then(Value::as_str),
            ) else {
                continue;
            };
            if list.iter().any(|(n, ..)| n == name) {
                continue;
            }
            let description = s
                .pointer("/interface/shortDescription")
                .or_else(|| s.get("shortDescription"))
                .or_else(|| s.get("description"))
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned();
            list.push((name.to_owned(), path.to_owned(), description));
        }
    }
    list
}

/// The commands the composer offers for Codex: the ones Agentloft runs
/// (through the app-server or its own UI), then the skills.
pub fn codex_commands(skills: &[(String, String, String)]) -> Vec<loft_protocol::SlashCommandInfo> {
    let mut out = loft_protocol::codex_builtin_commands();
    out.extend(
        skills
            .iter()
            .map(|(name, _, description)| loft_protocol::SlashCommandInfo {
                name: name.clone(),
                description: description.clone(),
                argument_hint: String::new(),
                builtin: false,
                insert: format!("${name}"),
            }),
    );
    out
}

impl Translator {
    pub fn new(
        cwd: String,
        model: Option<String>,
        mode: Option<PermissionMode>,
        resume: Option<String>,
    ) -> Self {
        Self {
            cwd,
            model,
            mode,
            resume,
            ..Self::default()
        }
    }

    /// A spawned subagent finished: its card completes with its reply.
    fn finish_spawn(&mut self, spawn: &str, failed: bool) -> Vec<Out> {
        let Some(reply) = self.open_spawns.remove(spawn) else {
            return vec![];
        };
        vec![Out::Event(HarnessEvent::ItemCompleted {
            native_id: spawn.to_owned(),
            body: None,
            tool_result: Some(ToolResult {
                output: reply,
                is_error: failed,
                images: Vec::new(),
            }),
            status: if failed {
                ItemStatus::Failed
            } else {
                ItemStatus::Completed
            },
        })]
    }

    /// Notifications from a subagent's thread: items become steps of its
    /// card (ids prefixed: each thread numbers its own items); its turn
    /// ending completes the card.
    fn on_agent_notification(&mut self, tid: String, method: &str, p: &Value) -> Vec<Out> {
        let spawn = match self.agents.get(&tid) {
            Some(s) => s.clone(),
            None => match self.unclaimed.pop_front() {
                Some(s) => {
                    self.agents.insert(tid.clone(), s.clone());
                    s
                }
                None => return vec![],
            },
        };
        let local = |id: &str| format!("{tid}:{id}");
        match method {
            "item/started" => {
                let item = p.get("item").unwrap_or(&Value::Null);
                if item.get("type").and_then(Value::as_str) == Some("collabAgentToolCall") {
                    return vec![];
                }
                match item_started(item, &self.cwd) {
                    Some(HarnessEvent::ItemStarted {
                        native_id, body, ..
                    }) => {
                        vec![Out::Event(HarnessEvent::ItemStarted {
                            native_id: local(&native_id),
                            body,
                            parent: Some(spawn),
                        })]
                    }
                    _ => vec![],
                }
            }
            "item/completed" => {
                let item = p.get("item").unwrap_or(&Value::Null);
                if item.get("type").and_then(Value::as_str) == Some("agentMessage")
                    && let Some(text) = item.get("text").and_then(Value::as_str)
                    && let Some(reply) = self.open_spawns.get_mut(&spawn)
                {
                    *reply = text.to_owned();
                }
                match item_completed(item, &self.cwd) {
                    Some(HarnessEvent::ItemCompleted {
                        native_id,
                        body,
                        tool_result,
                        status,
                    }) => {
                        let mut out = vec![Out::Event(HarnessEvent::ItemCompleted {
                            native_id: local(&native_id),
                            body,
                            tool_result,
                            status,
                        })];
                        // A helper asks the person as well.
                        out.extend(crate::asked::asked(item).map(Out::Event));
                        out
                    }
                    _ => vec![],
                }
            }
            "item/agentMessage/delta"
            | "item/reasoning/summaryTextDelta"
            | "item/reasoning/textDelta"
            | "item/commandExecution/outputDelta"
            | "item/fileChange/outputDelta" => {
                let channel = match method {
                    "item/agentMessage/delta" => DeltaChannel::Text,
                    "item/reasoning/summaryTextDelta" | "item/reasoning/textDelta" => {
                        DeltaChannel::Reasoning
                    }
                    _ => DeltaChannel::Output,
                };
                delta(p, channel)
                    .into_iter()
                    .map(|o| match o {
                        Out::Event(HarnessEvent::ItemDelta {
                            native_id,
                            channel,
                            text,
                        }) => Out::Event(HarnessEvent::ItemDelta {
                            native_id: local(&native_id),
                            channel,
                            text,
                        }),
                        other => other,
                    })
                    .collect()
            }
            "turn/completed" => {
                let failed = p.pointer("/turn/status").and_then(Value::as_str) == Some("failed");
                self.finish_spawn(&spawn, failed)
            }
            _ => vec![],
        }
    }

    /// Codex's subagent lifecycle (`subAgentActivity`): `started` is a new
    /// agent (its card, titled from its path: `/root/count_files` →
    /// "Count files"), `completed` / `interrupted` end it. Messages between
    /// agents (`interacted`) aren't shown.
    fn on_subagent_activity(&mut self, completed: bool, item: &Value) -> Vec<Out> {
        let get = |k: &str| item.get(k).and_then(Value::as_str);
        let (Some(id), Some(agent)) = (get("id"), get("agentThreadId")) else {
            return vec![];
        };
        match get("kind") {
            Some("started") if !completed => {
                let leaf = get("agentPath")
                    .and_then(|p| p.rsplit('/').next())
                    .filter(|l| !l.is_empty())
                    .unwrap_or("agent")
                    .replace(['_', '-'], " ");
                let mut chars = leaf.chars();
                let title = chars
                    .next()
                    .map(|c| c.to_uppercase().collect::<String>() + chars.as_str())
                    .unwrap_or_default();
                self.agents.insert(agent.to_owned(), id.to_owned());
                self.spawn_titles.insert(id.to_owned(), title.clone());
                self.open_spawns.insert(id.to_owned(), String::new());
                vec![Out::Event(HarnessEvent::ItemStarted {
                    native_id: id.to_owned(),
                    body: ItemBody::ToolCall {
                        tool: "Agent".into(),
                        tool_kind: ToolKind::Subagent,
                        title: title.clone(),
                        input: json!({
                            "description": title,
                            "model": item.get("model"),
                            "effort": item.get("reasoningEffort"),
                            "path": get("agentPath"),
                        }),
                        output: None,
                        is_error: false,
                        images: Vec::new(),
                    },
                    parent: None,
                })]
            }
            Some("completed" | "interrupted") if completed => match self.agents.get(agent).cloned()
            {
                Some(spawn) => self.finish_spawn(&spawn, false),
                None => vec![],
            },
            _ => vec![],
        }
    }

    /// Codex's collab tools: `spawnAgent` is an agent card (running until
    /// its agent's turn ends); the others are rows naming the agents.
    fn on_collab(&mut self, completed: bool, item: &Value) -> Vec<Out> {
        let Some(id) = item.get("id").and_then(Value::as_str).map(str::to_owned) else {
            return vec![];
        };
        let tool = item.get("tool").and_then(Value::as_str).unwrap_or_default();
        let prompt = item
            .get("prompt")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        let receivers: Vec<String> = item
            .get("receiverThreadIds")
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(Value::as_str)
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default();
        let failed = item.get("status").and_then(Value::as_str) == Some("failed");
        let names = |me: &Self| {
            // No targets given: the agents still running.
            let targets: Vec<String> = if receivers.is_empty() {
                me.agents
                    .iter()
                    .filter(|(_, s)| me.open_spawns.contains_key(*s))
                    .map(|(t, _)| t.clone())
                    .collect()
            } else {
                receivers.clone()
            };
            let list: Vec<String> = targets
                .iter()
                .map(|r| {
                    me.agents
                        .get(r)
                        .and_then(|s| me.spawn_titles.get(s))
                        .map(|t| format!("“{t}”"))
                        .unwrap_or_else(|| "an agent".into())
                })
                .collect();
            let mut list = list;
            list.sort();
            list.join(", ")
        };
        // Agents Codex reports as finished.
        let finished: Vec<(String, bool)> = item
            .get("agentsStates")
            .and_then(Value::as_object)
            .map(|m| {
                m.iter()
                    .filter_map(|(tid, st)| {
                        let status = st.get("status").and_then(Value::as_str)?;
                        let done = matches!(
                            status,
                            "completed" | "errored" | "shutdown" | "interrupted" | "notFound"
                        );
                        done.then(|| (tid.clone(), status == "errored"))
                    })
                    .collect()
            })
            .unwrap_or_default();
        let mut out = Vec::new();
        if tool == "spawnAgent" {
            if !completed {
                let title: String = prompt
                    .lines()
                    .map(str::trim)
                    .find(|l| !l.is_empty())
                    .unwrap_or("Codex agent")
                    .chars()
                    .take(80)
                    .collect();
                self.spawn_titles.insert(id.clone(), title.clone());
                self.open_spawns.insert(id.clone(), String::new());
                self.unclaimed.push_back(id.clone());
                out.push(Out::Event(HarnessEvent::ItemStarted {
                    native_id: id,
                    body: ItemBody::ToolCall {
                        tool: "Agent".into(),
                        tool_kind: ToolKind::Subagent,
                        title: title.clone(),
                        input: json!({
                            "prompt": prompt,
                            "description": title,
                            "model": item.get("model"),
                            "effort": item.get("reasoningEffort"),
                        }),
                        output: None,
                        is_error: false,
                        images: Vec::new(),
                    },
                    parent: None,
                }));
                return out;
            }
            for r in &receivers {
                self.unclaimed.retain(|s| s != &id);
                self.agents.insert(r.clone(), id.clone());
            }
            if failed {
                out.extend(self.finish_spawn(&id, true));
            }
        } else {
            let (name, title) = match tool {
                "wait" => ("Wait for agents", names(self)),
                "sendInput" | "sendMessage" | "followupTask" => (
                    "Message agent",
                    format!("{}: {}", names(self), prompt.lines().next().unwrap_or("")),
                ),
                "closeAgent" => ("Close agent", names(self)),
                "interruptAgent" => ("Stop agent", names(self)),
                "resumeAgent" => ("Resume agent", names(self)),
                _ => ("List agents", String::new()),
            };
            if !completed {
                out.push(Out::Event(HarnessEvent::ItemStarted {
                    native_id: id,
                    body: ItemBody::ToolCall {
                        tool: name.into(),
                        tool_kind: ToolKind::Other,
                        title,
                        input: json!({ "agents": receivers }),
                        output: None,
                        is_error: false,
                        images: Vec::new(),
                    },
                    parent: None,
                }));
                return out;
            }
            out.push(Out::Event(HarnessEvent::ItemCompleted {
                native_id: id,
                body: None,
                tool_result: None,
                status: if failed {
                    ItemStatus::Failed
                } else {
                    ItemStatus::Completed
                },
            }));
        }
        for (tid, errored) in finished {
            if let Some(spawn) = self.agents.get(&tid).cloned() {
                if let Some(msg) = item
                    .pointer(&format!("/agentsStates/{tid}/message"))
                    .and_then(Value::as_str)
                    && let Some(reply) = self.open_spawns.get_mut(&spawn)
                    && reply.is_empty()
                {
                    *reply = msg.to_owned();
                }
                out.extend(self.finish_spawn(&spawn, errored));
            }
        }
        out
    }

    fn request(&mut self, kind: Pending, method: &str, params: Value) -> Value {
        self.next_id += 1;
        self.pending.insert(self.next_id, kind);
        json!({ "id": self.next_id, "method": method, "params": params })
    }

    /// Ask for a status report (account, limits, usage history); answered
    /// with `Out::Reply` carrying the returned query id.
    pub fn query(&mut self) -> (u64, Vec<Out>) {
        self.ask(QueryPart::ALL)
    }

    /// The same for the plan's limits alone.
    pub fn limits(&mut self) -> (u64, Vec<Out>) {
        self.ask(&[QueryPart::RateLimits])
    }

    fn ask(&mut self, parts: &'static [QueryPart]) -> (u64, Vec<Out>) {
        self.next_query += 1;
        let query = self.next_query;
        self.queries.insert(query, (parts, serde_json::Map::new()));
        if !self.ready {
            self.deferred.push(query);
            return (query, vec![]);
        }
        (query, self.query_requests(query))
    }

    fn query_requests(&mut self, query: u64) -> Vec<Out> {
        let parts = self.queries.get(&query).map_or(&[][..], |(p, _)| *p);
        parts
            .iter()
            .map(|&part| {
                Out::Send(self.request(Pending::Query { query, part }, part.method(), json!({})))
            })
            .collect()
    }

    /// One part of `query` came back; the reply goes out once all have.
    fn query_part(&mut self, query: u64, part: QueryPart, value: Value) -> Vec<Out> {
        let Some((wanted, parts)) = self.queries.get_mut(&query) else {
            return vec![];
        };
        parts.insert(part.key().to_owned(), value);
        if parts.len() < wanted.len() {
            return vec![];
        }
        let (_, mut parts) = self.queries.remove(&query).unwrap_or_default();
        parts.insert(
            "tokenUsage".into(),
            self.token_usage.clone().unwrap_or(Value::Null),
        );
        parts.insert(
            "session".into(),
            json!({
                "model": self.model,
                "effort": self.effort,
                "cwd": self.cwd,
                "threadId": self.thread_id,
            }),
        );
        vec![Out::Reply {
            query,
            result: Ok(Value::Object(parts)),
        }]
    }

    // -- outgoing -----------------------------------------------------------

    pub fn initialize(&mut self) -> Value {
        self.request(
            Pending::Initialize,
            "initialize",
            json!({
                "clientInfo": { "name": "agentloft", "version": env!("CARGO_PKG_VERSION") },
                "capabilities": { "experimentalApi": true },
            }),
        )
    }

    /// Who pays: it only looks at what it knows, nothing goes out.
    fn ask_account(&mut self) -> Out {
        Out::Send(self.request(Pending::Account, "account/read", json!({})))
    }

    /// The settings a conversation opens with, if it goes without something.
    /// Codex (0.180.0) puts each table in the place of all it was started
    /// with, and adds the person's file: so what it was started with has to
    /// be in it.
    fn left_out(&self) -> serde_json::Map<String, Value> {
        let mut settings = serde_json::Map::new();
        let Some(own) = &self.own else {
            return settings;
        };
        let Some(started_with) = &own.started_with else {
            return settings;
        };
        let without = &self.given.without;
        for (table, names) in [
            ("mcp_servers", &without.servers),
            ("plugins", &without.plugins),
            ("apps", &without.apps),
        ] {
            // (It refuses the whole conversation for a server it doesn't
            // know. An app needn't be in the settings.)
            let has = own.tables.get(table);
            let is_known =
                |name: &&String| table == "apps" || has.is_some_and(|names| names.contains(*name));
            let mut all = match &started_with[table] {
                Value::Object(all) => all.clone(),
                _ => serde_json::Map::new(),
            };
            let mut is_any = false;
            for name in names.iter().filter(is_known) {
                is_any = true;
                match all.get_mut(name).and_then(Value::as_object_mut) {
                    Some(one) => drop(one.insert("enabled".into(), json!(false))),
                    None => drop(all.insert(name.clone(), json!({ "enabled": false }))),
                }
            }
            if is_any {
                settings.insert(table.into(), Value::Object(all));
            }
        }
        if !without.skills.is_empty() {
            // (A list takes the place of the person's own, so theirs goes
            // along: what is off stays off.)
            let is_other = |entry: &&Value| {
                let path = entry["path"].as_str();
                path.is_none_or(|path| !without.skills.contains(path))
            };
            let theirs = own.skills.iter().filter(is_other).cloned();
            let off = without.skills.iter();
            let off = off.map(|path| json!({ "path": path, "enabled": false }));
            let all: Vec<_> = theirs.chain(off).collect();
            settings.insert("skills".into(), json!({ "config": all }));
        }
        settings
    }

    /// Put the picked model and mode into what opens a thread.
    fn choose(&self, params: &mut Value) {
        for (table, settings) in self.left_out() {
            params["config"][table] = settings;
        }
        // Said of a conversation that goes on in any case: Codex keeps those
        // it had, and the person may have taken one away since.
        let goes_on = self.resume.is_some() || self.fork_from.is_some();
        if goes_on || !self.given.folders.is_empty() {
            params["runtimeWorkspaceRoots"] = json!(self.roots());
        }
        if let Some(model) = &self.model {
            params["model"] = json!(model);
        }
        if let Some(mode) = self.mode {
            let (approval, sandbox) = thread_policy(mode);
            params["approvalPolicy"] = json!(approval);
            params["approvalsReviewer"] = json!(reviewer(mode));
            let id = self.mode_id.as_deref().filter(|_| !self.without_profile);
            if id.is_some() {
                params["approvalPolicy"] = json!(profile_approval(mode));
            }
            // A new one opens in the person's own profile, for what that keeps
            // closed. One that goes on may do so by itself, and that profile
            // may allow more than the mode.
            let is_less = mode != PermissionMode::FullAccess && !goes_on;
            let own = self.own_profile().filter(|_| is_less);
            match id.filter(|id| !is_codexs(id)).or(own) {
                Some(profile) => params["permissions"] = json!(profile),
                None => params["sandbox"] = json!(sandbox),
            }
        } else if let Some(own) = self.defaults.as_ref().filter(|_| self.left_mode) {
            // As near as this request can say it; a turn says it in full.
            let sandbox = match own.pointer("/sandbox/type").and_then(Value::as_str) {
                Some("dangerFullAccess") => "danger-full-access",
                Some("workspaceWrite") => "workspace-write",
                _ => "read-only",
            };
            params["approvalPolicy"] = own["approvalPolicy"].clone();
            params["approvalsReviewer"] = own_reviewer(own);
            match active_profile(own) {
                Some(profile) => params["permissions"] = json!(profile),
                None => params["sandbox"] = json!(sandbox),
            }
        }
    }

    fn own_profile(&self) -> Option<&str> {
        self.own.as_ref()?.profile.as_deref()
    }

    /// Before Codex works in a mode of its own that is less than full access:
    /// what puts back what the person's profile keeps closed. The mode is said
    /// right after it, not once it is answered: a goal may start a turn in
    /// between, and that profile may allow more.
    fn close_first(&mut self, thread: &Value) -> Option<Out> {
        let mode = self
            .mode
            .filter(|mode| *mode != PermissionMode::FullAccess)?;
        if self.is_closed || self.mode_id.as_deref().is_some_and(|id| !is_codexs(id)) {
            return None;
        }
        let profile = self.own_profile()?.to_owned();
        let approval = match self.mode_id {
            Some(_) => profile_approval(mode),
            None => thread_policy(mode).0,
        };
        let mut settings = json!({ "threadId": thread, "permissions": profile,
            "approvalPolicy": approval, "approvalsReviewer": reviewer(mode) });
        // An organization may allow a reviewer only for some.
        if let Some(model) = &self.model {
            settings["model"] = json!(model);
        }
        let kind = Pending::Closes(profile.clone());
        let request = self.request(kind, "thread/settings/update", settings);
        let sent = request["id"].as_u64().unwrap_or_default();
        self.codex_modes.push((sent, (self.mode, Some(profile))));
        Some(Out::Send(request))
    }

    /// Codex's answer to that: whether `profile` holds.
    fn closed(&mut self, id: u64, profile: String, error: Option<&Value>) -> Vec<Out> {
        let Some(error) = error else {
            let full = |(sent, (mode, _)): &(u64, Mode)| {
                *sent > id && *mode == Some(PermissionMode::FullAccess)
            };
            self.is_closed = !self.codex_modes.iter().any(full);
            return vec![];
        };
        let why = error["message"].as_str().unwrap_or("it didn't say why");
        if why.contains("disallowed by requirements") {
            // Nor would Codex by itself use it.
            if self.own_profile() != Some(&profile) {
                return vec![];
            }
            let out = self.not_used("Your organization doesn't allow your Codex profile");
            return out.into_iter().collect();
        }
        let held = match self.pending.get_mut(&(id + 1)) {
            Some(Pending::Settings(held)) => held.take(),
            _ => None,
        };
        // They may have given it another name.
        let again = Pending::OwnAgain(profile, why.to_owned(), held);
        let params = self.reads_config();
        vec![Out::Send(self.request(again, "config/read", params))]
    }

    /// The person's profile can't be used in this conversation: that is said.
    fn not_used(&mut self, why: &str) -> Option<Out> {
        let profile = self.own.as_mut()?.profile.take()?;
        Some(warns(format!(
            "{why} “{profile}”, so what it denies may not be blocked in this chat."
        )))
    }

    /// The settings as they are now, after Codex refused `profile`.
    fn read_again(
        &mut self,
        profile: &str,
        why: String,
        held: Option<Held>,
        v: &Value,
    ) -> Vec<Out> {
        let why = match (config_in(v), str_at(v, "/error/message")) {
            (Some(said), _) => {
                self.own = Some(OwnConfig::of(said));
                why
            }
            (None, error) if error.contains(NO_USUAL_PROFILE) => {
                self.own = Some(OwnConfig::default());
                why
            }
            (None, error) => error,
        };
        if self.own_profile() != Some(profile) {
            self.told_goal = None;
            self.told = None;
            return match held {
                Some(then) => self.begin(then.0, then.1, then.2),
                None => self.tell_goal(),
            };
        }
        match held {
            Some(held) => self.not_started(&held, &format!("your profile “{profile}”"), &why),
            // Codex is in the picked mode, only without what the profile denies.
            None if self.goal_active => vec![warns(format!(
                "Codex didn't take your profile “{profile}”, so what it denies isn't blocked while it works toward the goal: {why}"
            ))],
            None => vec![],
        }
    }

    /// Codex isn't in the mode `held` was to run in.
    fn not_started(&mut self, held: &Held, what: &str, why: &str) -> Vec<Out> {
        let why = format!("Codex didn't take {what}, so nothing was started: {why}");
        if self.own_turn_pending {
            return self.not_begun(TurnStatus::Failed, Some(why));
        }
        // A turn of Codex's own runs meanwhile.
        let mut out = vec![warns(why)];
        out.extend(Self::held_back(held));
        out
    }

    /// The next message tries again, with the settings as they are then.
    fn cannot_open(&mut self, why: &str) -> Vec<Out> {
        (self.not_opened, self.without_profile) = (true, false);
        (self.told, self.own, self.defaults) = (None, None, None);
        self.not_begun(TurnStatus::Failed, Some(format!("Codex: {why}")))
    }

    /// Codex said no to a mode for something in the person's settings, and
    /// it can be tried again: without what their organization doesn't allow, or
    /// with what Codex has by itself now that their profile has another name.
    fn goes_with_less(&mut self, why: &str) -> bool {
        if self.mode.is_none() && why.contains("default_permissions") {
            let own = self.defaults.as_ref().filter(|_| self.left_mode);
            let profile = own.and_then(active_profile).map(str::to_owned);
            if profile == self.refused {
                (self.refused, self.defaults) = (None, None);
                return false;
            }
            (self.refused, self.defaults) = (profile, None);
            return true;
        }
        // Not what closes more, which nobody forbids.
        let own = self.own.as_mut().filter(|_| why.contains("sandboxPolicy"));
        own.is_some_and(|own| {
            let before = own.folder.len();
            (own.folder).retain(|key, _| key != "networkAccess" && key != "writableRoots");
            own.folder.len() < before
        })
    }

    /// The folders it works in.
    fn roots(&self) -> Vec<&Path> {
        let folders = self.given.folders.iter().map(PathBuf::as_path);
        std::iter::once(Path::new(&self.cwd))
            .chain(folders)
            .collect()
    }

    fn picks(&self) -> Picks {
        (
            self.model.clone(),
            self.effort.clone(),
            self.mode,
            self.mode_id.clone(),
        )
    }

    /// Put the model, effort and mode for this turn and those after it into
    /// `params`: the picked one, or Codex's own in place of one that was
    /// taken back. Whether there was any.
    fn choose_for_turns(&self, params: &mut Value) -> bool {
        let own = |left: bool, key: &str| {
            let defaults = self.defaults.as_ref().filter(|_| left)?;
            defaults.get(key).filter(|v| !v.is_null()).cloned()
        };
        let (mut approval, mut sandbox) = match self.mode.map(turn_policy) {
            Some((approval, sandbox)) => (Some(approval), Some(sandbox)),
            None => (
                own(self.left_mode, "approvalPolicy"),
                own(self.left_mode, "sandbox"),
            ),
        };
        let reviewer = match self.mode {
            Some(mode) => Some(json!(reviewer(mode))),
            None => self
                .defaults
                .as_ref()
                .filter(|_| self.left_mode)
                .map(own_reviewer),
        };
        // Either a profile or a sandbox, never both. Codex's own modes go as a
        // sandbox: by their name they leave out what the person's settings
        // open or close beside.
        let picked = self.mode.zip(self.mode_id.as_deref());
        if let Some((mode, _)) = picked {
            approval = Some(json!(profile_approval(mode)));
        }
        let profile = match self.mode {
            Some(_) => picked.map(|(_, id)| id).filter(|id| !is_codexs(id)),
            None => (self.defaults.as_ref())
                .filter(|_| self.left_mode)
                .and_then(active_profile),
        };
        if let Some(own) = &self.own
            && self.mode.is_some()
            && let Some(Value::Object(policy)) = &mut sandbox
            && policy["type"] == "workspaceWrite"
        {
            policy.extend(own.folder.clone());
        }
        let sandbox = sandbox.filter(|_| profile.is_none());
        let model = self.model.as_ref().map(|m| json!(m));
        let effort = self.effort.as_ref().map(|e| json!(e));
        let service_tier = if self.service_tier_picked {
            self.service_tier.as_deref().map(|t| json!(t))
        } else if self.service_tier_needs_reset {
            Some(json!(DEFAULT_SERVICE_TIER))
        } else {
            None
        };
        let mut any = false;
        for (key, value) in [
            ("model", model.or_else(|| own(self.left_model, "model"))),
            (
                "effort",
                effort.or_else(|| own(self.left_effort, "reasoningEffort")),
            ),
            ("serviceTier", service_tier),
            ("approvalPolicy", approval),
            ("approvalsReviewer", reviewer),
            ("sandboxPolicy", sandbox),
            ("permissions", profile.map(|id| json!(id))),
        ] {
            if let Some(value) = value {
                params[key] = value;
                any = true;
            }
        }
        any
    }

    fn mark_service_tier_sent(&mut self) {
        if self.service_tier_picked {
            if let Some(tier) = self.service_tier.as_deref() {
                self.service_tier_sent = tier != DEFAULT_SERVICE_TIER;
                self.service_tier_needs_reset = false;
            }
        } else if self.service_tier_needs_reset {
            self.service_tier_sent = false;
            self.service_tier_needs_reset = false;
        }
    }

    /// Something picked was taken back, and what Codex has by itself isn't
    /// known yet.
    fn needs_defaults(&self) -> bool {
        self.defaults.is_none()
            && ((self.left_model && self.model.is_none())
                || (self.left_effort && self.effort.is_none())
                || (self.left_mode && self.mode.is_none()))
    }

    fn ask_defaults(&mut self, then: Option<Held>) -> Vec<Out> {
        let params = json!({ "cwd": self.cwd, "ephemeral": true });
        vec![Out::Send(self.request(
            Pending::Defaults(then),
            "thread/start",
            params,
        ))]
    }

    /// Send a request that sets Codex to work, with the model, the effort
    /// and the mode as they are now. A `turn/start` carries them; ahead of
    /// anything else they are said, and it goes out once Codex took them.
    fn begin(&mut self, then: Pending, method: &'static str, mut params: Value) -> Vec<Out> {
        if self.needs_defaults() {
            return self.ask_defaults(Some(Box::new((then, method, params))));
        }
        let closes = self.close_first(&params["threadId"]);
        let picks = Some(self.picks());
        self.on_its_way = (method == "turn/start").then(|| params.clone());
        if method == "turn/start" && closes.is_none() {
            self.choose_for_turns(&mut params);
            self.mark_service_tier_sent();
            self.told = picks;
        } else if closes.is_some() || self.told != picks {
            let mut settings = json!({ "threadId": params["threadId"] });
            let any = self.choose_for_turns(&mut settings);
            self.mark_service_tier_sent();
            self.told = picks;
            if any {
                let then = Pending::Settings(Some(Box::new((then, method, params))));
                let request = self.request(then, "thread/settings/update", settings);
                self.sends_mode(&request);
                return closes.into_iter().chain([Out::Send(request)]).collect();
            }
        }
        // Only now: until here the person could take it back.
        let allowed = std::mem::take(&mut self.allowed);
        let thread = str_at(&params, "/threadId");
        let mut out = self.say_allowed(allowed, &thread);
        if method == "turn/start"
            && let Some(words) = self.beside.take()
        {
            let says = json!({
                "type": "message",
                "role": "developer",
                "content": [{ "type": "input_text", "text": words }],
            });
            let items = json!({ "threadId": thread, "items": [says] });
            out.push(Out::Send(self.request(
                Pending::Beside,
                "thread/inject_items",
                items,
            )));
        }
        let request = self.request(then, method, params);
        if method == "turn/start" {
            self.turn_modes = vec![(self.mode, self.mode_id.clone())];
            self.sends_mode(&request);
        }
        out.push(Out::Send(request));
        out
    }

    /// A pick for the turns Codex starts by itself toward a goal; for
    /// others it goes with our next `turn/start`.
    fn tell_goal(&mut self) -> Vec<Out> {
        let picks = Some(self.picks());
        let Some(thread) = self
            .thread_id
            .clone()
            .filter(|_| self.goal_active && self.told != picks && self.told_goal != picks)
        else {
            return vec![];
        };
        if self.needs_defaults() {
            let asked = |p: &Pending| matches!(p, Pending::Defaults(_));
            if self.pending.values().any(asked) {
                return vec![]; // told with the answer
            }
            return self.ask_defaults(None);
        }
        let closes = self.close_first(&json!(thread));
        let mut settings = json!({ "threadId": thread });
        let any = self.choose_for_turns(&mut settings);
        self.mark_service_tier_sent();
        self.told.clone_from(&picks);
        self.told_goal = picks;
        if !any {
            return vec![];
        }
        let request = self.request(Pending::Settings(None), "thread/settings/update", settings);
        self.sends_mode(&request);
        closes.into_iter().chain([Out::Send(request)]).collect()
    }

    /// What Codex is told before it opens the conversation: one request, and
    /// the next once that is answered.
    fn tell_first(&mut self) -> Option<Value> {
        if let Some(skills) = &self.given.skills
            && !std::mem::replace(&mut self.gave_skills, true)
        {
            // For this process alone, which runs one conversation.
            let params = json!({ "extraRoots": [skills.folder] });
            return Some(self.request(Pending::GiveSkills, "skills/extraRoots/set", params));
        }
        if self.own.is_none() {
            let params = self.reads_config();
            return Some(self.request(Pending::OwnConfig, "config/read", params));
        }
        None
    }

    fn reads_config(&self) -> Value {
        match self.given.without.is_empty() {
            true => json!({ "cwd": self.cwd }),
            false => json!({ "cwd": self.cwd, "includeLayers": true, "excludeOrigins": true }),
        }
    }

    /// The words that take the place of the person's own, with those. A
    /// conversation that goes on has the ones it began with in its history,
    /// and gets these once Codex shortens that (0.180.0).
    fn instructions(&self) -> Option<String> {
        let own = self.own.as_ref().filter(|own| own.is_read)?;
        let project = self.given.instructions.as_ref().map(|i| &i.text);
        if self.standing_note.is_none() && project.is_none() {
            return None;
        }
        let all = [self.standing_note.as_ref(), project, own.words.as_ref()];
        let all: Vec<&str> = all.into_iter().flatten().map(String::as_str).collect();
        Some(all.join("\n\n"))
    }

    /// Said once in a conversation, as it begins.
    fn goes_without(&self, what: &str) -> Option<Out> {
        let text = given::goes_without("Codex", &[what]).filter(|_| self.resume.is_none())?;
        Some(Out::Event(HarnessEvent::Notice {
            level: NoticeLevel::Warning,
            text,
        }))
    }

    fn open_thread(&mut self) -> Vec<Out> {
        if let Some(first) = self.tell_first() {
            return vec![Out::Send(first)];
        }
        // A conversation may go on by itself (toward a goal) once it is
        // open: Codex's own mode is known before that.
        if (self.resume.is_some() || self.fork_from.is_some()) && self.needs_defaults() {
            return self.ask_defaults(None);
        }
        let instructions = self.instructions();
        let request = match (self.resume.clone(), self.fork_from.clone()) {
            (Some(id), _) => {
                // Not where it ran before: that folder may be gone, and this
                // is the one whose files the person was asked about.
                let mut params = json!({ "threadId": id, "cwd": self.cwd });
                if let Some(text) = instructions {
                    params["developerInstructions"] = json!(text);
                }
                // Without them Codex goes on as it was last told to.
                self.choose(&mut params);
                self.request(Pending::ThreadResume, "thread/resume", params)
            }
            (None, Some(parent)) => {
                // Native fork (ADR-0011), into this thread's own cwd.
                let mut params = json!({ "threadId": parent, "cwd": self.cwd });
                if let Some(at) = &self.fork_at {
                    params["lastTurnId"] = json!(at);
                }
                if let Some(text) = instructions {
                    params["developerInstructions"] = json!(text);
                }
                self.choose(&mut params);
                self.request(Pending::ThreadFork, "thread/fork", params)
            }
            (None, None) => {
                let mut params = json!({ "cwd": self.cwd });
                if let Some(text) = instructions {
                    params["developerInstructions"] = json!(text);
                }
                self.choose(&mut params);
                (self.left_model, self.left_effort, self.left_mode) = (false, false, false);
                self.plain_start = self.model.is_none() && self.mode.is_none();
                self.request(Pending::ThreadStart, "thread/start", params)
            }
        };
        self.sends_mode(&request);
        let said = &request["params"];
        let is_new = request["method"] == "thread/start";
        // Unless the answer says otherwise.
        self.is_closed = is_new && said.get("sandbox").is_none();
        vec![Out::Send(request)]
    }

    fn turn_start(&mut self, text: &str, images: &[String], thread: &str) -> Vec<Out> {
        let trimmed = text.trim();
        if let Some(rest) = trimmed.strip_prefix("/goal")
            && (rest.is_empty() || rest.starts_with(char::is_whitespace))
        {
            return self.goal_command(rest.trim(), thread);
        }
        if let Some(rest) = trimmed.strip_prefix("/review")
            && (rest.is_empty() || rest.starts_with(char::is_whitespace))
        {
            let rest = rest.trim();
            let target = if rest.is_empty() {
                json!({ "type": "uncommittedChanges" })
            } else {
                json!({ "type": "custom", "instructions": rest })
            };
            return self.begin(
                Pending::TurnStart,
                "review/start",
                json!({ "threadId": thread, "target": target }),
            );
        }
        self.turn_start_request(text, images, thread)
    }

    /// `/goal [objective | pause | resume | clear]`.
    fn goal_command(&mut self, args: &str, thread: &str) -> Vec<Out> {
        let id = json!({ "threadId": thread });
        let set = |status: &str| json!({ "threadId": thread, "status": status, "origin": "user" });
        match args {
            "" => vec![Out::Send(self.request(
                Pending::GoalShow,
                "thread/goal/get",
                id,
            ))],
            "pause" => vec![Out::Send(self.request(
                Pending::GoalSay("Goal paused."),
                "thread/goal/set",
                set("paused"),
            ))],
            "resume" => self.begin(
                Pending::GoalSay(GOAL_RESUMED),
                "thread/goal/set",
                set("active"),
            ),
            "clear" => vec![Out::Send(self.request(
                Pending::GoalSay("Goal cleared."),
                "thread/goal/clear",
                json!({ "threadId": thread, "origin": "user" }),
            ))],
            objective => {
                // Codex starts a turn of its own toward an active goal.
                self.begin(
                    Pending::GoalStart,
                    "thread/goal/set",
                    json!({ "threadId": thread, "objective": objective, "status": "active", "origin": "user" }),
                )
            }
        }
    }

    /// Says so when Codex's process begins, or ceases, to hold something
    /// that would be lost with it while no turn runs.
    fn holds(&mut self) -> Vec<Out> {
        let now = self.goal_active || self.terminals;
        if std::mem::replace(&mut self.holds, now) == now {
            return vec![];
        }
        vec![Out::Event(HarnessEvent::Holds(now))]
    }

    /// When to [`Self::look`], if nothing else is said. The end of a command
    /// can come late or never (openai/codex#64531): then it would seem to run
    /// until its turn is over, and Codex to hold something for ever.
    pub fn next_look(&self) -> Option<Duration> {
        let mut open = self.commands.values();
        if open.any(|c| c.passed && c.asked.is_none()) {
            return Some(self.look_in);
        }
        self.terminals.then_some(LEFT_RUNNING_LOOK)
    }

    /// The question of that name is closed: what it was about runs now, or
    /// its end is due.
    fn answered(&mut self, name: &str) {
        for command in self.commands.values_mut() {
            if command.asked.as_deref() == Some(name) {
                command.asked = None;
                command.ran = true;
                self.look_in = FIRST_LOOK;
            }
        }
    }

    pub fn look(&mut self) -> Vec<Out> {
        self.look_in = (self.look_in * 2).min(LAST_LOOK);
        let ask = self.ask_terminals();
        self.look = ask.is_some().then_some(self.next_id);
        ask.into_iter().collect()
    }

    /// `running`: what Codex lists. A command that is missing twice in a row
    /// has ended; the first time its end may still be on its way.
    fn looked(&mut self, running: &[Value]) -> Vec<Out> {
        let listed: HashSet<&str> = (running.iter())
            .filter_map(|c| c.get("itemId").and_then(Value::as_str))
            .collect();
        let mut ended = Vec::new();
        for (id, command) in &mut self.commands {
            let is_there = listed.contains(id.as_str());
            command.ran |= is_there;
            let is_looked_for = command.passed && command.asked.is_none();
            if is_there || !command.ran || !is_looked_for {
                command.missed = false;
            } else if std::mem::replace(&mut command.missed, true) {
                ended.push(id.clone());
            } else {
                self.look_in = FIRST_LOOK;
            }
        }
        let end = |native_id: String| {
            self.commands.remove(&native_id);
            Out::Event(HarnessEvent::ItemCompleted {
                native_id,
                body: None,
                tool_result: None,
                status: ItemStatus::Completed,
            })
        };
        ended.into_iter().map(end).collect()
    }

    /// Codex begins with `item`: the commands still open were passed.
    fn passes(&mut self, item: &Value) {
        let id = item.get("id").and_then(Value::as_str).unwrap_or_default();
        for (_, command) in self.commands.iter_mut().filter(|(open, _)| *open != id) {
            if !std::mem::replace(&mut command.passed, true) {
                self.look_in = FIRST_LOOK;
            }
        }
        if item.get("type").and_then(Value::as_str) != Some("commandExecution") {
            return;
        }
        if self.commands.len() >= MAX_OPEN {
            self.commands.clear();
        }
        let command = self.commands.entry(id.to_owned()).or_default();
        command.ran |= item.get("processId").is_some_and(Value::is_string);
    }

    /// Ask which commands Codex left running.
    fn ask_terminals(&mut self) -> Option<Out> {
        let thread = self.thread_id.clone()?;
        Some(Out::Send(self.request(
            Pending::Terminals,
            "thread/backgroundTerminals/list",
            json!({ "threadId": thread }),
        )))
    }

    /// A reply from Agentloft itself that ends the current turn. What was
    /// written meanwhile is the next one.
    fn say(&mut self, text: String) -> Vec<Out> {
        let mut out = self.note(text);
        out.extend(if std::mem::take(&mut self.stop_asked) {
            self.unsent()
        } else {
            self.leftover_steers()
        });
        out
    }

    fn note(&mut self, text: String) -> Vec<Out> {
        self.own_turn_pending = false;
        self.next_note += 1;
        let native_id = format!("loft-note-{}", self.next_note);
        let mut out = self.deny_open();
        out.extend([
            Out::Event(HarnessEvent::ItemStarted {
                parent: None,
                native_id: native_id.clone(),
                body: ItemBody::AssistantMessage {
                    text: String::new(),
                },
            }),
            Out::Event(HarnessEvent::ItemCompleted {
                native_id,
                body: Some(ItemBody::AssistantMessage { text }),
                tool_result: None,
                status: ItemStatus::Completed,
            }),
            Out::Event(HarnessEvent::TurnCompleted {
                status: TurnStatus::Completed,
                usage: None,
                error: None,
            }),
        ]);
        out
    }

    /// Our turn is over before it began, and what was written into it goes
    /// nowhere: the person can send it again.
    fn not_begun(&mut self, status: TurnStatus, error: Option<String>) -> Vec<Out> {
        self.own_turn_pending = false;
        self.stop_asked = false;
        let mut allowed = std::mem::take(&mut self.allowed);
        let queued = std::mem::take(&mut self.queued);
        allowed.extend(queued.into_iter().flat_map(|(message, _)| message.allowed));
        for message in &mut self.steer_backlog {
            allowed.append(&mut message.allowed);
        }
        let mut out = self.deny_open();
        out.push(Out::Event(HarnessEvent::Unsent));
        if status != TurnStatus::Interrupted && !allowed.is_empty() {
            out.push(Out::Event(HarnessEvent::NotToldAllowed(allowed)));
        }
        out.push(Out::Event(HarnessEvent::TurnCompleted {
            status,
            usage: None,
            error,
        }));
        out.extend(self.unsent());
        out
    }

    /// Take back the requests still held here.
    fn drop_held(&mut self) -> Vec<Held> {
        let mut held: Vec<(u64, Held)> = Vec::new();
        for (id, waits) in &mut self.pending {
            if let Pending::Settings(then)
            | Pending::Defaults(then)
            | Pending::OwnAgain(_, _, then) = waits
            {
                held.extend(then.take().map(|then| (*id, then)));
            }
        }
        held.sort_by_key(|(id, _)| *id);
        held.into_iter().map(|(_, then)| then).collect()
    }

    /// Says that a held request doesn't go out, if a message is in it.
    fn held_back(held: &Held) -> Option<Out> {
        let text = held.2.pointer("/input/0/text").and_then(Value::as_str)?;
        Some(Out::Event(HarnessEvent::Notice {
            level: NoticeLevel::Warning,
            text: format!("Not sent: {text}"),
        }))
    }

    /// Messages that waited for our turn and won't be sent.
    fn unsent(&mut self) -> Vec<Out> {
        std::mem::take(&mut self.steer_backlog)
            .into_iter()
            .map(|message| {
                Out::Event(HarnessEvent::Notice {
                    level: NoticeLevel::Warning,
                    text: format!("Not sent: {}", message.text),
                })
            })
            .collect()
    }

    /// Our turn has its id: what waited for it goes out.
    fn begun(&mut self) -> Vec<Out> {
        if self.turn_id.is_none() || !std::mem::take(&mut self.stop_asked) {
            return self.flush_steers();
        }
        let mut out = self.interrupt();
        out.extend(self.unsent());
        out
    }

    fn turn_start_request(&mut self, text: &str, images: &[String], thread: &str) -> Vec<Out> {
        // A Codex command, run through the app-server as a turn of its own.
        if text.trim() == "/compact" {
            return vec![Out::Send(self.request(
                Pending::TurnStart,
                "thread/compact/start",
                json!({ "threadId": thread }),
            ))];
        }
        let mut input = vec![json!({ "type": "text", "text": text })];
        // `$skill` mentions bring the skill along.
        for word in text.split_whitespace() {
            let name = word
                .trim_start_matches('$')
                .trim_end_matches(|c: char| !c.is_alphanumeric());
            if word.starts_with('$')
                && let Some((_, path)) = self.skills.iter().find(|(n, _)| n == name)
            {
                input.push(json!({ "type": "skill", "name": name, "path": path }));
            }
        }
        input.extend(
            images
                .iter()
                .map(|path| json!({ "type": "localImage", "path": path })),
        );
        let params = json!({
            "threadId": thread,
            "input": input,
        });
        self.begin(Pending::TurnStart, "turn/start", params)
    }

    fn turn_start_with_handoff(
        &mut self,
        text: &str,
        images: &[String],
        handoff: Option<HandoffContext>,
        thread: &str,
    ) -> Vec<Out> {
        let Some(handoff) = handoff else {
            return self.turn_start(text, images, thread);
        };
        let mut items = Vec::with_capacity(handoff.messages.len() + 1);
        items.push(json!({
            "type": "message",
            "role": "user",
            "content": [{ "type": "input_text", "text": handoff.header }],
        }));
        for msg in handoff.messages {
            let (role, content_type) = match msg.role {
                HandoffRole::User => ("user", "input_text"),
                HandoffRole::Assistant => ("assistant", "output_text"),
            };
            items.push(json!({
                "type": "message",
                "role": role,
                "content": [{ "type": content_type, "text": msg.text }],
            }));
        }
        vec![Out::Send(self.request(
            Pending::InjectItems {
                text: text.to_owned(),
                images: images.to_vec(),
                inline: handoff.inline,
            },
            "thread/inject_items",
            json!({
                "threadId": thread,
                "items": items,
            }),
        ))]
    }

    /// What the turn that ends used, and the whole thread. `None`: nothing, or
    /// Codex doesn't say.
    fn turn_used(&mut self) -> Option<Usage> {
        let before = self.counted_before.take();
        let before = before.or_else(|| self.is_new.then(Counts::default));
        let now = self.counted.as_ref()?;
        if before.as_ref() == Some(now) {
            return None;
        }
        let gained = before.and_then(|before| now.since(&before));
        Some(Usage {
            whole: now.tokens(vec![]).map(|tokens| {
                Box::new(ChatCount {
                    tokens: Some(tokens),
                    ..ChatCount::default()
                })
            }),
            ..gained.unwrap_or_default().usage(vec![])
        })
    }

    pub fn start_turn(&mut self, text: &str) -> Vec<Out> {
        self.start_turn_with(text, &[])
    }

    /// A prompt with image file paths (`localImage` inputs).
    pub fn start_turn_with(&mut self, text: &str, images: &[String]) -> Vec<Out> {
        self.start_turn_with_handoff(Message::of(text, images), None)
    }

    /// A prompt with an optional cross-harness handoff.
    pub fn start_turn_with_handoff(
        &mut self,
        message: Message,
        handoff: Option<HandoffContext>,
    ) -> Vec<Out> {
        self.interrupted = false;
        self.stop_asked = false;
        self.counted_before.clone_from(&self.counted);
        self.turn_modes.clear();
        self.own_turn_pending = true;
        let mut out = vec![Out::Event(HarnessEvent::TurnStarted)];
        match self.thread_id.clone() {
            Some(thread) => {
                self.allowed = message.allowed;
                self.beside = message.beside;
                let (text, images) = (&message.text, &message.images);
                out.extend(self.turn_start_with_handoff(text, images, handoff, &thread))
            }
            None => {
                self.queued.push_back((message, handoff));
                // It couldn't be opened for the message before.
                if std::mem::take(&mut self.not_opened) {
                    if self.ready {
                        out.extend(self.open_thread());
                    } else {
                        out.push(Out::Send(self.initialize()));
                    }
                }
            }
        }
        out
    }

    /// A message for the running turn (`turn/steer`); with no turn
    /// running, a new one.
    pub fn steer_with(&mut self, text: &str, images: &[String]) -> Vec<Out> {
        self.steer(Message::of(text, images))
    }

    pub fn steer(&mut self, message: Message) -> Vec<Out> {
        let (Some(thread), Some(turn)) = (self.thread_id.clone(), self.turn_id.clone()) else {
            if self.own_turn_pending || !self.queued.is_empty() {
                // Our turn is on its way: steer it once it has an id.
                self.steer_backlog.push(message);
                return vec![];
            }
            return self.start_turn_with_handoff(message, None);
        };
        // Codex takes another mode with the next turn only.
        if self.turn_allows_more() {
            self.steer_backlog.push(message);
            return vec![Out::Event(HarnessEvent::Notice {
                level: NoticeLevel::Info,
                text: "Codex takes this message in the mode you picked, once it is done here."
                    .into(),
            })];
        }
        let mut input = vec![json!({ "type": "text", "text": message.text })];
        input.extend(
            (message.images.iter()).map(|path| json!({ "type": "localImage", "path": path })),
        );
        let mut outs = self.say_allowed(message.allowed, &thread);
        outs.push(Out::Send(self.request(
            Pending::Steer(message.text, message.images),
            "turn/steer",
            json!({ "threadId": thread, "expectedTurnId": turn, "input": input }),
        )));
        outs
    }

    /// Whether the running turn may do more than the mode picked since.
    fn turn_allows_more(&self) -> bool {
        let more = |runs_in: &Mode| match (runs_in, (self.mode, &self.mode_id)) {
            ((Some(runs), None), (Some(picked), None)) => *runs > picked,
            ((mode, id), picked) => (*mode, id) != picked,
        };
        self.turn_modes.iter().any(more)
    }

    /// Codex runs a turn: in the mode that was sent with it, else in the one
    /// it has.
    fn turn_runs(&mut self, turn: &str) {
        self.turn_id = Some(turn.to_owned());
        if self.turn_modes.is_empty() {
            let modes = self.codex_modes.iter().map(|(_, mode)| mode.clone());
            self.turn_modes = modes.collect();
        }
    }

    /// A request that puts Codex into the picked mode goes out.
    fn sends_mode(&mut self, request: &Value) {
        self.is_closed &= self.mode != Some(PermissionMode::FullAccess);
        let id = self.mode_id.clone().filter(|_| !self.without_profile);
        let sent = request["id"].as_u64().unwrap_or_default();
        self.codex_modes.push((sent, (self.mode, id)));
    }

    /// The mode that was in the request `id`, which is answered: whether
    /// Codex took it.
    fn mode_answered(&mut self, id: u64, taken: bool) -> Option<Mode> {
        let at = self.codex_modes.iter().position(|(sent, _)| *sent == id)?;
        if taken {
            self.codex_modes.drain(..at);
            return Some(self.codex_modes[0].1.clone());
        }
        Some(self.codex_modes.remove(at).1)
    }

    /// Send the messages that waited for the turn's id.
    fn flush_steers(&mut self) -> Vec<Out> {
        std::mem::take(&mut self.steer_backlog)
            .into_iter()
            .flat_map(|message| self.steer(message))
            .collect()
    }

    /// Messages still waiting when the turn ended run as the next turn.
    fn leftover_steers(&mut self) -> Vec<Out> {
        let backlog = std::mem::take(&mut self.steer_backlog);
        if backlog.is_empty() {
            return vec![];
        }
        let all = backlog
            .into_iter()
            .fold(Message::default(), |mut all, message| {
                if !all.text.is_empty() {
                    all.text.push_str("\n\n");
                }
                all.text.push_str(&message.text);
                all.images.extend(message.images);
                all.allowed.extend(message.allowed);
                all
            });
        self.start_turn_with_handoff(all, None)
    }

    pub fn interrupt(&mut self) -> Vec<Out> {
        // Still with us: it never goes out.
        let held = self.drop_held();
        self.allowed.clear();
        let (Some(thread), Some(turn)) = (self.thread_id.clone(), self.turn_id.clone()) else {
            if !self.own_turn_pending {
                return vec![];
            }
            if !held.is_empty() || !self.queued.is_empty() {
                return self.not_begun(TurnStatus::Interrupted, None);
            }
            self.stop_asked = true;
            return vec![];
        };
        self.interrupted = true;
        // Codex's own turn (toward a goal) came before the message did.
        let mut out: Vec<Out> = held.iter().filter_map(Self::held_back).collect();
        out.push(Out::Send(self.request(
            Pending::Other,
            "turn/interrupt",
            json!({ "threadId": thread, "turnId": turn }),
        )));
        out.extend(self.unsent());
        out
    }

    pub fn set_model(&mut self, model: Option<String>) -> Vec<Out> {
        self.left_model |= self.model.is_some();
        self.model = model;
        self.tell_goal()
    }

    /// Switches model and resets a sticky service tier if the new model does
    /// not support it.
    pub fn set_model_with_tiers(
        &mut self,
        model: Option<String>,
        supported_tiers: Option<&[&str]>,
    ) -> Vec<Out> {
        let tiers = supported_tiers.unwrap_or(&[]);
        let tier_unsupported = self
            .service_tier
            .as_deref()
            .is_some_and(|t| t != DEFAULT_SERVICE_TIER && !tiers.contains(&t));
        if tier_unsupported
            || (tiers.is_empty()
                && (self.service_tier_sent
                    || self
                        .service_tier
                        .as_deref()
                        .is_some_and(|t| t != DEFAULT_SERVICE_TIER)))
        {
            self.service_tier = None;
            self.service_tier_picked = false;
            if self.service_tier_sent {
                self.service_tier_needs_reset = true;
            }
        }
        self.set_model(model)
    }

    /// Explicitly sets a speed tier (`"default"` or one supported by the model).
    pub fn set_service_tier(
        &mut self,
        tier: &str,
        supported_tiers: &[&str],
    ) -> Result<Vec<Out>, String> {
        if supported_tiers.is_empty()
            || (tier != DEFAULT_SERVICE_TIER && !supported_tiers.contains(&tier))
        {
            return Err(format!("{tier} isn't a speed tier of this model."));
        }
        self.service_tier = Some(tier.to_owned());
        self.service_tier_picked = true;
        self.service_tier_needs_reset = false;
        Ok(self.tell_goal())
    }

    pub fn set_effort(&mut self, effort: Option<String>) -> Vec<Out> {
        self.left_effort |= self.effort.is_some();
        self.effort = effort;
        self.tell_goal()
    }

    pub fn set_mode(&mut self, mode: Option<PermissionMode>, id: Option<String>) -> Vec<Out> {
        self.mode_id = id;
        self.set_permission_mode(mode)
    }

    pub fn set_permission_mode(&mut self, mode: Option<PermissionMode>) -> Vec<Out> {
        self.left_mode |= self.mode.is_some();
        self.mode = mode;
        self.tell_goal()
    }

    pub fn respond(
        &mut self,
        request_id: &str,
        decision: DecisionKind,
        reply: Option<RequestReply>,
    ) -> Vec<Out> {
        let Some(open) = self.approvals.take(request_id) else {
            return vec![];
        };
        self.answered(request_id);
        if decision == DecisionKind::DenyAndStop {
            self.interrupted = true;
        }
        let kind = open.kind;
        let mut out = vec![
            Self::answer(open, decision, reply),
            Out::Event(HarnessEvent::RequestResolved {
                native_id: request_id.to_owned(),
            }),
        ];
        // A question has no "cancel" answer: stop the turn ourselves.
        if decision == DecisionKind::DenyAndStop {
            out.extend(match kind {
                ApprovalKind::UserInput => self.interrupt(),
                _ => self.unsent(),
            });
        }
        out
    }

    /// A turn ends, and its cards with it: whoever still waits (a subagent)
    /// hears no.
    fn deny_open(&mut self) -> Vec<Out> {
        let mut out = Vec::new();
        for (native_id, open) in self.approvals.take_all() {
            out.push(Self::answer(open, DecisionKind::Deny, None));
            out.push(Out::Event(HarnessEvent::RequestResolved { native_id }));
        }
        out
    }

    fn answer(open: OpenApproval, decision: DecisionKind, reply: Option<RequestReply>) -> Out {
        let result = match open.kind {
            ApprovalKind::Decision => json!({
                "decision": decision_value(
                    decision,
                    &open.available,
                    open.command.as_deref(),
                    open.had_raw_available,
                    open.is_human_command,
                )
            }),
            ApprovalKind::Permissions => {
                if !open.permissions_cut
                    && let Some(granted) = open.granted_permissions
                {
                    match decision {
                        DecisionKind::AllowOnce => {
                            json!({ "permissions": granted, "scope": "turn" })
                        }
                        DecisionKind::AllowSession => {
                            json!({ "permissions": granted, "scope": "session" })
                        }
                        DecisionKind::Deny | DecisionKind::DenyAndStop => {
                            json!({ "permissions": {}, "scope": "turn" })
                        }
                    }
                } else {
                    json!({ "permissions": {}, "scope": "turn" })
                }
            }
            ApprovalKind::McpTool => mcp_action(decision),
            ApprovalKind::UserInput => {
                // Skipped (or stopped): no answers.
                let answers: serde_json::Map<String, Value> = reply
                    .filter(|_| {
                        matches!(
                            decision,
                            DecisionKind::AllowOnce | DecisionKind::AllowSession
                        )
                    })
                    .map(|r| r.answers)
                    .unwrap_or_default()
                    .into_iter()
                    .map(|a| (a.id, json!({ "answers": a.answers })))
                    .collect();
                json!({ "answers": answers })
            }
        };
        Out::Send(json!({ "id": open.rpc_id, "result": result }))
    }

    // -- incoming -----------------------------------------------------------

    pub fn on_line(&mut self, line: &str) -> Vec<Out> {
        match serde_json::from_str::<Value>(line) {
            Ok(v) => self.on_value(&v),
            Err(err) => {
                tracing::warn!(%err, "unparseable codex line");
                vec![]
            }
        }
    }

    pub fn on_value(&mut self, v: &Value) -> Vec<Out> {
        let method = v.get("method").and_then(Value::as_str);
        match (method, v.get("id")) {
            (Some(m), Some(id)) => {
                self.on_server_request(m, id.clone(), v.get("params").unwrap_or(&Value::Null))
            }
            (Some(m), None) => self.on_notification(m, v.get("params").unwrap_or(&Value::Null)),
            (None, Some(id)) => self.on_response(id, v),
            (None, None) => vec![],
        }
    }

    fn on_response(&mut self, id: &Value, v: &Value) -> Vec<Out> {
        let Some((id, kind)) = id
            .as_u64()
            .and_then(|id| self.pending.remove(&id).map(|kind| (id, kind)))
        else {
            return vec![];
        };
        let mode = self.mode_answered(id, v.get("error").is_none());
        let kind = match (kind, v.get("error")) {
            // Nor in what is only near to their own, with that left open.
            (Pending::Defaults(then @ Some(_)), Some(_)) if self.own_profile().is_some() => {
                Pending::Settings(then)
            }
            (kind, _) => kind,
        };
        match kind {
            Pending::Settings(then) if v.get("error").is_some() => {
                self.told = None;
                let why = v.pointer("/error/message").and_then(Value::as_str);
                let why = why.unwrap_or("it didn't say why");
                if self.goes_with_less(why) {
                    return match then {
                        Some(then) => self.begin(then.0, then.1, then.2),
                        None => {
                            self.told_goal = None;
                            self.tell_goal()
                        }
                    };
                }
                return match then {
                    Some(then) => self.not_started(&then, "this thread's model and mode", why),
                    None => vec![warns(format!(
                        "Codex didn't take the new model or mode for what it is doing: {why}"
                    ))],
                };
            }
            // What was picked meanwhile goes first, too.
            Pending::Settings(then) => {
                self.refused = None;
                return match then {
                    Some(then) => self.begin(then.0, then.1, then.2),
                    None => self.tell_goal(),
                };
            }
            Pending::Defaults(then) => {
                let mut out = Vec::new();
                self.defaults = v.get("result").cloned();
                if self.defaults.is_none() {
                    // A Codex that can't say asks, as the rest of the app
                    // takes a thread with no mode to do.
                    let (approval, sandbox) = turn_policy(PermissionMode::AskAll);
                    self.defaults = Some(json!({"approvalPolicy": approval,
                        "approvalsReviewer": "user", "sandbox": sandbox}));
                    let mut text = "Codex didn't say which mode it has by itself, so it asks before each step.".to_owned();
                    if let Some(own) = self.own_profile().filter(|_| !self.is_closed) {
                        text += &format!(" What your profile “{own}” denies isn't blocked.");
                    }
                    out.push(warns(text));
                }
                if let Some(own) = v.get("result")
                    && active_profile(own).is_none()
                    && !self.is_closed
                {
                    out.extend(self.not_used("Codex doesn't use your profile"));
                }
                if let Some(aside) = v.pointer("/result/thread/id").and_then(Value::as_str) {
                    self.asides.insert(aside.to_owned());
                    let params = json!({ "threadId": aside });
                    out.push(Out::Send(self.request(
                        Pending::LetGo,
                        "thread/unsubscribe",
                        params,
                    )));
                }
                out.extend(match then {
                    Some(then) => self.begin(then.0, then.1, then.2),
                    None if self.thread_id.is_none() => self.open_thread(),
                    None => self.tell_goal(),
                });
                if v.get("error").is_some() && self.own_profile().is_some() {
                    // Asked again with the next message.
                    (self.defaults, self.told) = (None, None);
                }
                return out;
            }
            Pending::LetGo => return vec![],
            Pending::GiveSkills => {
                let mut out = Vec::new();
                if v.get("error").is_some() {
                    out.extend(self.goes_without("skills"));
                }
                out.extend(self.open_thread());
                return out;
            }
            Pending::Closes(profile) => return self.closed(id, profile, v.get("error")),
            Pending::OwnAgain(profile, why, held) => {
                return self.read_again(&profile, why, held, v);
            }
            // Codex by itself wouldn't open one with such settings; in a mode of
            // ours it does, and leaves open what they close. An older one
            // doesn't know the question, and profiles of which none is named
            // as the usual one close nothing.
            Pending::OwnConfig
                if let Some(error) = v.get("error")
                    && !matches!(error["code"].as_i64(), Some(-32600 | -32601))
                    && let why = str_at(error, "/message")
                    && !why.contains(NO_USUAL_PROFILE) =>
            {
                return self.cannot_open(&format!("can't use your settings: {why}"));
            }
            Pending::OwnConfig => {
                let mut out = Vec::new();
                let own = config_in(v).map(OwnConfig::of);
                if own.is_none() && self.given.instructions.is_some() {
                    out.extend(self.goes_without("instructions"));
                }
                let tells = own.as_ref().is_some_and(|own| own.started_with.is_some());
                if !tells && !self.given.without.is_empty() {
                    out.push(Out::Event(HarnessEvent::Notice {
                        level: NoticeLevel::Warning,
                        text: given::leaves_none_out("Codex"),
                    }));
                }
                self.own = Some(own.unwrap_or_default());
                out.extend(self.open_thread());
                return out;
            }
            Pending::Beside => {
                let has = v.get("error").is_none();
                return has
                    .then_some(Out::Event(HarnessEvent::Told))
                    .into_iter()
                    .collect();
            }
            Pending::AllowHeld => {
                let failed = v.get("error").is_some();
                let notice = failed.then(|| HarnessEvent::Notice {
                    level: NoticeLevel::Warning,
                    text: "Codex didn't take what you allowed. It may hold it back again.".into(),
                });
                return notice.map(Out::Event).into_iter().collect();
            }
            Pending::Terminals => {
                if self.pending.values().any(|p| *p == Pending::Terminals) {
                    return vec![]; // a later answer is on its way
                }
                let running = v.pointer("/result/data").and_then(Value::as_array);
                self.terminals = running.is_some_and(|running| !running.is_empty());
                let mut out = self.holds();
                let is_whole = v.pointer("/result/nextCursor").is_none_or(Value::is_null);
                if self.look.take() == Some(id)
                    && let Some(running) = running.filter(|_| is_whole)
                {
                    out.extend(self.looked(running));
                }
                return out;
            }
            // Codex's turn toward the goal has begun already, as ours.
            Pending::GoalStart if v.get("error").is_none() && !self.own_turn_pending => {
                return vec![];
            }
            Pending::GoalStart | Pending::GoalSay(_) => {
                let text = match kind {
                    Pending::GoalSay(text) => text,
                    _ => "Goal set.",
                };
                return match v.get("error") {
                    Some(err) => self.say(format!(
                        "Codex: {}",
                        err.get("message")
                            .and_then(Value::as_str)
                            .unwrap_or("goal request failed")
                    )),
                    // Codex goes to work by itself now: what was written
                    // meanwhile goes into that turn.
                    None if kind == Pending::GoalStart || text == GOAL_RESUMED => {
                        self.note(text.to_owned())
                    }
                    None => self.say(text.to_owned()),
                };
            }
            Pending::GoalShow => {
                let goal = v.pointer("/result/goal").filter(|g| !g.is_null());
                let text = match goal {
                    None => "No goal is set. Start one with `/goal <objective>`.".to_owned(),
                    Some(g) => format!(
                        "**Goal:** {}\n\nStatus: {}",
                        g.get("objective")
                            .and_then(Value::as_str)
                            .unwrap_or("(none)"),
                        g.get("status").and_then(Value::as_str).unwrap_or("unknown")
                    ),
                };
                return self.say(text);
            }
            _ => {}
        }
        if let Pending::Query { query, part } = kind {
            let value = v.get("result").cloned().unwrap_or(Value::Null);
            // A part that failed is just missing from the report, unless it was
            // the only one.
            let alone = (self.queries.get(&query)).is_some_and(|(wanted, _)| wanted.len() == 1);
            if value.is_null() && alone {
                self.queries.remove(&query);
                let why = v.pointer("/error/message").and_then(Value::as_str);
                let result = Err(why.unwrap_or("Codex didn't answer").to_owned());
                return vec![Out::Reply { query, result }];
            }
            return self.query_part(query, part, value);
        }
        if let Some(err) = v.get("error") {
            let msg = err
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or("request failed")
                .to_owned();
            return match kind {
                // Perhaps only for the profile: without it first, and the
                // turn, which has it, says what is wrong with that.
                Pending::ThreadResume | Pending::ThreadFork
                    if let Some((_, profile @ Some(id))) = &mode
                        && !is_codexs(id) =>
                {
                    self.without_profile = self.mode_id == *profile;
                    self.open_thread()
                }
                // The profile it was in is gone from the person's settings:
                // it goes on in what Codex has by itself.
                Pending::ThreadResume | Pending::ThreadFork
                    if self.mode.is_none()
                        && !self.left_mode
                        && msg.contains("default_permissions") =>
                {
                    self.left_mode = true;
                    let mut out = vec![warns(
                        "The Codex profile this chat was in is no longer in your settings. It goes on in Codex's default, which may allow more."
                            .into(),
                    )];
                    out.extend(self.open_thread());
                    out
                }
                // Not the conversation, but the person's settings: it goes on
                // once they are put right.
                Pending::ThreadResume | Pending::ThreadFork
                    if msg.starts_with("failed to load configuration") =>
                {
                    self.cannot_open(&msg)
                }
                Pending::ThreadResume | Pending::ThreadFork => {
                    vec![Out::Event(loft_harness::lost_chat(&msg))]
                }
                Pending::InjectItems {
                    text,
                    images,
                    inline,
                } => {
                    let code = err.get("code").and_then(Value::as_i64);
                    // Only `-32601` (method not found on older Codex CLIs)
                    // falls back to inline context before history mutation;
                    // any other error leaves injection ambiguous and fails the turn.
                    if code == Some(-32601)
                        && let Some(thread) = self.thread_id.clone()
                    {
                        let prompt = if inline.is_empty() {
                            text
                        } else {
                            format!("{inline}\n\nUser message:\n{text}")
                        };
                        let mut out = vec![Out::Event(HarnessEvent::HandoffDelivered {
                            injected: false,
                        })];
                        out.extend(self.turn_start(&prompt, &images, &thread));
                        out
                    } else {
                        self.not_begun(TurnStatus::Failed, Some(format!("Codex: {msg}")))
                    }
                }
                Pending::TurnStart
                    if !self.stop_asked
                        && self.on_its_way.is_some()
                        && self.goes_with_less(&msg) =>
                {
                    let params = self.on_its_way.take().unwrap_or_default();
                    self.begin(Pending::TurnStart, "turn/start", params)
                }
                Pending::Initialize | Pending::ThreadStart => self.cannot_open(&msg),
                Pending::TurnStart => {
                    self.told = None;
                    // Codex says so of a profile it has no longer, one the
                    // turn was to have: "default_permissions refers to …".
                    let for_mode = mode.is_some_and(|(_, profile)| profile.is_some())
                        && msg.contains("default_permissions");
                    let mut out = Vec::new();
                    if for_mode {
                        out.push(Out::Event(HarnessEvent::NeedsMode));
                    }
                    out.extend(self.not_begun(TurnStatus::Failed, Some(format!("Codex: {msg}"))));
                    out
                }
                // The turn ended before the message got in: it starts the
                // next one.
                Pending::Steer(text, images) => self.start_turn_with(&text, &images),
                Pending::Skills => vec![Out::Event(HarnessEvent::CommandsAvailable(
                    codex_commands(&[]),
                ))],
                Pending::GoalStart
                | Pending::Settings(_)
                | Pending::Defaults(_)
                | Pending::LetGo
                | Pending::GiveSkills
                | Pending::OwnConfig
                | Pending::OwnAgain(..)
                | Pending::Closes(_)
                | Pending::AllowHeld
                | Pending::Beside
                | Pending::Terminals
                | Pending::GoalShow
                | Pending::GoalSay(_)
                // (An older Codex doesn't know the question.)
                | Pending::Account => vec![],
                Pending::Other | Pending::Query { .. } => vec![Out::Event(HarnessEvent::Notice {
                    level: NoticeLevel::Warning,
                    text: format!("Codex: {msg}"),
                })],
            };
        }
        let result = v.get("result").unwrap_or(&Value::Null);
        match kind {
            Pending::Initialize => {
                self.ready = true;
                let mut out = vec![Out::Send(json!({ "method": "initialized" }))];
                out.extend(self.open_thread());
                for query in std::mem::take(&mut self.deferred) {
                    out.extend(self.query_requests(query));
                }
                out
            }
            Pending::ThreadStart | Pending::ThreadResume | Pending::ThreadFork => {
                let thread = result
                    .pointer("/thread/id")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned();
                self.thread_id = Some(thread.clone());
                self.is_new = kind == Pending::ThreadStart;
                // Where their organization doesn't allow it, Codex takes
                // something else in its place.
                let is = result.pointer("/activePermissionProfile/id");
                self.is_closed &= is.and_then(Value::as_str) == self.own_profile();
                self.without_profile = false;
                if std::mem::take(&mut self.plain_start) {
                    self.defaults = Some(result.clone());
                }
                let mut out = vec![Out::Event(HarnessEvent::SessionReady {
                    models: vec![],
                    native_session_id: thread.clone(),
                    model: result
                        .get("model")
                        .and_then(Value::as_str)
                        .map(str::to_owned),
                    slash_commands: vec![],
                })];
                let cwd = self.cwd.clone();
                out.push(Out::Send(self.request(
                    Pending::Skills,
                    "skills/list",
                    json!({ "cwds": [cwd] }),
                )));
                let provider = result.get("modelProvider").and_then(Value::as_str);
                self.provider = provider.map(str::to_owned);
                out.push(self.ask_account());
                while let Some((message, handoff)) = self.queued.pop_front() {
                    let (text, images) = (message.text, message.images);
                    self.allowed.extend(message.allowed);
                    self.beside = message.beside;
                    out.extend(self.turn_start_with_handoff(&text, &images, handoff, &thread));
                }
                out
            }
            Pending::InjectItems { text, images, .. } => {
                let mut out = vec![Out::Event(HarnessEvent::HandoffDelivered {
                    injected: true,
                })];
                if let Some(thread) = self.thread_id.clone() {
                    out.extend(self.turn_start(&text, &images, &thread));
                }
                out
            }
            Pending::Skills => {
                let list = skills_from(result);
                self.skills = list
                    .iter()
                    .map(|(n, p, _)| (n.clone(), p.clone()))
                    .collect();
                vec![Out::Event(HarnessEvent::CommandsAvailable(codex_commands(
                    &list,
                )))]
            }
            Pending::Account => {
                let pay = crate::pay::read(result, self.provider.as_deref());
                vec![Out::Event(HarnessEvent::Pays(pay))]
            }
            Pending::TurnStart => {
                (self.refused, self.on_its_way) = (None, None);
                if let Some(mode) = mode {
                    self.turn_modes = vec![mode];
                }
                if let Some(turn) = result.pointer("/turn/id").and_then(Value::as_str) {
                    self.turn_runs(turn);
                }
                self.begun()
            }
            Pending::Other
            | Pending::Steer(..)
            | Pending::Query { .. }
            | Pending::GoalStart
            | Pending::Settings(_)
            | Pending::Defaults(_)
            | Pending::LetGo
            | Pending::GiveSkills
            | Pending::OwnConfig
            | Pending::OwnAgain(..)
            | Pending::Closes(_)
            | Pending::AllowHeld
            | Pending::Beside
            | Pending::Terminals
            | Pending::GoalShow
            | Pending::GoalSay(_) => vec![],
        }
    }

    fn on_notification(&mut self, method: &str, p: &Value) -> Vec<Out> {
        if method == "thread/started"
            && p.pointer("/thread/ephemeral") == Some(&Value::Bool(true))
            && self
                .pending
                .values()
                .any(|p| matches!(p, Pending::Defaults(_)))
            && let Some(aside) = p.pointer("/thread/id").and_then(Value::as_str)
        {
            self.asides.insert(aside.to_owned());
        }
        if p.get("threadId")
            .and_then(Value::as_str)
            .is_some_and(|tid| self.asides.contains(tid))
        {
            return vec![];
        }
        if p.pointer("/item/type").and_then(Value::as_str) == Some("fileChange") {
            let item = (str_at(p, "/threadId"), str_at(p, "/item/id"));
            match (method, p.pointer("/item/changes").and_then(Value::as_array)) {
                ("item/started", Some(changes)) => {
                    // More than can be under way: some never ended.
                    if self.changes.len() >= 1000 {
                        self.changes.clear();
                    }
                    self.changes.insert(item, changes.clone());
                }
                ("item/completed", _) => {
                    self.changes.remove(&item);
                }
                _ => {}
            }
        }
        let sent = match p.pointer("/item/type").and_then(Value::as_str) {
            Some("mcpToolCall") => p.pointer("/item/arguments"),
            Some("commandExecution") => p.pointer("/item/command"),
            _ => None,
        };
        if let Some(sent) = sent {
            let item = (str_at(p, "/threadId"), str_at(p, "/item/id"));
            // One too long for a card isn't offered there.
            if method == "item/started" && sent.to_string().len() <= MAX_REVIEW {
                if self.sent.len() >= 1000 {
                    self.sent.clear();
                }
                self.sent.insert(item, sent.clone());
            } else if method == "item/completed" {
                self.sent.remove(&item);
            }
        }
        if method == "turn/completed" {
            let ended = str_at(p, "/threadId");
            self.changes.retain(|(thread, _), _| *thread != ended);
            // A command can outlast it, and more be typed into it.
            (self.sent).retain(|(thread, _), sent| *thread != ended || sent.is_string());
        }
        // Its reviewer's word on a step, a subagent's too.
        if method == "item/autoApprovalReview/completed" {
            return self.reviewed(p);
        }
        // Codex no longer needs the answer to a request, a subagent's too.
        if method == "serverRequest/resolved" {
            let id = p.get("requestId").map(id_string).unwrap_or_default();
            let withdrawn = self.approvals.withdraw(&id);
            if let Some((name, _)) = &withdrawn {
                self.answered(name);
            }
            return withdrawn
                .map(|(native_id, _)| Out::Event(HarnessEvent::RequestResolved { native_id }))
                .into_iter()
                .collect();
        }
        // A subagent's own thread: its steps go on its card, nothing else.
        if let (Some(tid), Some(main)) = (
            p.get("threadId").and_then(Value::as_str),
            self.thread_id.as_deref(),
        ) && tid != main
        {
            return self.on_agent_notification(tid.to_owned(), method, p);
        }
        if matches!(method, "item/started" | "item/completed") {
            match p.pointer("/item/type").and_then(Value::as_str) {
                Some("collabAgentToolCall") => {
                    let item = p.get("item").cloned().unwrap_or(Value::Null);
                    return self.on_collab(method == "item/completed", &item);
                }
                Some("subAgentActivity") => {
                    let item = p.get("item").cloned().unwrap_or(Value::Null);
                    return self.on_subagent_activity(method == "item/completed", &item);
                }
                _ => {}
            }
        }
        match method {
            "turn/started" => {
                let asked = self.pending.values().any(|p| *p == Pending::TurnStart);
                if asked || !self.own_turn_pending {
                    // Not surely ours: Codex may have begun one by itself.
                    self.turn_modes.clear();
                }
                let id = p.pointer("/turn/id").and_then(Value::as_str);
                let root = p.pointer("/turn/rootTurnId").and_then(Value::as_str);
                // Not one inside another (a review's), which counts with it.
                if root.is_none() || root == id {
                    self.counted_before.clone_from(&self.counted);
                }
                if let Some(turn) = id {
                    self.turn_runs(turn);
                }
                if std::mem::take(&mut self.own_turn_pending) {
                    self.begun()
                } else {
                    // Codex started this one itself (e.g. working toward a goal).
                    self.interrupted = false;
                    let mut out = vec![Out::Event(HarnessEvent::TurnStarted)];
                    out.extend(self.begun());
                    out
                }
            }
            "item/started" => {
                let item = p.get("item").unwrap_or(&Value::Null);
                if item.get("type").and_then(Value::as_str) == Some("contextCompaction") {
                    self.compacting = item.get("id").and_then(Value::as_str).map(str::to_owned);
                }
                self.passes(item);
                if item.get("type").and_then(Value::as_str) == Some("userMessage") {
                    let text = item.pointer("/content/0/text").and_then(Value::as_str);
                    let read = text.map(|t| Out::Event(HarnessEvent::Read(t.to_owned())));
                    return read.into_iter().collect();
                }
                item_started(item, &self.cwd)
                    .map(|e| vec![Out::Event(e)])
                    .unwrap_or_default()
            }
            "item/completed"
                if p.pointer("/item/type").and_then(Value::as_str) == Some("contextCompaction") =>
            {
                let (level, text) = (
                    NoticeLevel::Info,
                    "Conversation compacted: earlier turns are summarized for Codex.".to_owned(),
                );
                // In place of its "Compacting…" line when there was one.
                let id = p.pointer("/item/id").and_then(Value::as_str);
                let done = match self.compacting.take() {
                    Some(native_id) if Some(native_id.as_str()) == id => {
                        HarnessEvent::ItemCompleted {
                            native_id,
                            body: Some(ItemBody::Notice { level, text }),
                            tool_result: None,
                            status: ItemStatus::Completed,
                        }
                    }
                    _ => HarnessEvent::Notice { level, text },
                };
                vec![Out::Event(done), Out::Event(HarnessEvent::Shortened)]
            }
            "item/completed" => {
                let item = p.get("item").unwrap_or(&Value::Null);
                if let Some(id) = item.get("id").and_then(Value::as_str) {
                    self.commands.remove(id);
                }
                let mut out: Vec<Out> = item_completed(item, &self.cwd)
                    .map(Out::Event)
                    .into_iter()
                    .collect();
                out.extend(crate::asked::asked(item).map(Out::Event));
                // One of the commands left running has ended.
                if self.terminals
                    && item.get("type").and_then(Value::as_str) == Some("commandExecution")
                {
                    out.extend(self.ask_terminals());
                }
                out
            }
            "item/agentMessage/delta" => delta(p, DeltaChannel::Text),
            "item/reasoning/summaryTextDelta" | "item/reasoning/textDelta" => {
                delta(p, DeltaChannel::Reasoning)
            }
            "item/commandExecution/outputDelta" | "item/fileChange/outputDelta" => {
                let id = p.get("itemId").and_then(Value::as_str);
                if let Some(command) = id.and_then(|id| self.commands.get_mut(id)) {
                    command.ran = true;
                }
                delta(p, DeltaChannel::Output)
            }
            "account/updated" if self.thread_id.is_some() => vec![self.ask_account()],
            "account/rateLimits/updated" => {
                self.rate_limits = p.get("rateLimits").cloned();
                vec![]
            }
            "thread/tokenUsage/updated" => {
                self.token_usage = p.get("tokenUsage").cloned();
                if let Some(total) = p.pointer("/tokenUsage/total").and_then(Counts::codex) {
                    self.counted = Some(total);
                }
                // The latest step's tokens are what the context holds now.
                let n = |k: &str| p.pointer(k).and_then(Value::as_u64).unwrap_or(0);
                let tokens =
                    n("/tokenUsage/last/totalTokens").max(n("/tokenUsage/last/inputTokens"));
                if tokens == 0 {
                    return vec![];
                }
                vec![Out::Event(HarnessEvent::ContextUsed(ContextUse {
                    tokens,
                    window: p
                        .pointer("/tokenUsage/modelContextWindow")
                        .and_then(Value::as_u64),
                }))]
            }
            "turn/completed" => {
                let turn = p.get("turn").unwrap_or(&Value::Null);
                let marker = turn.get("id").and_then(Value::as_str).map(|id| {
                    Out::Event(HarnessEvent::TurnMarker {
                        native_turn: id.to_owned(),
                    })
                });
                let status = match turn.get("status").and_then(Value::as_str) {
                    Some("completed") => TurnStatus::Completed,
                    Some("interrupted") => TurnStatus::Interrupted,
                    _ if self.interrupted => TurnStatus::Interrupted,
                    _ => TurnStatus::Failed,
                };
                let error = (status == TurnStatus::Failed).then(|| {
                    turn.pointer("/error/message")
                        .and_then(Value::as_str)
                        .unwrap_or("Codex turn failed")
                        .to_owned()
                });
                let usage = self.turn_used().map(|used| Usage {
                    duration_ms: turn.get("durationMs").and_then(Value::as_u64),
                    ..used
                });
                let mut out = self.deny_open();
                // Subagents not heard back from end with the turn.
                let open: Vec<String> = self.open_spawns.keys().cloned().collect();
                for spawn in open {
                    out.extend(self.finish_spawn(&spawn, false));
                }
                self.turn_id = None;
                self.turn_modes.clear();
                self.interrupted = false;
                // With the turn their steps are over, whatever still runs.
                self.commands.clear();
                out.extend(marker);
                if status == TurnStatus::Failed
                    && matches!(
                        turn.pointer("/error/codexErrorInfo")
                            .and_then(Value::as_str),
                        Some("usageLimitExceeded" | "rateLimitExceeded")
                    )
                {
                    out.push(Out::Event(HarnessEvent::LimitReached(
                        loft_harness::LimitHit {
                            resets_at_ms: limit_resets_at(self.rate_limits.as_ref()),
                        },
                    )));
                }
                let why = turn.pointer("/error/codexErrorInfo");
                if status == TurnStatus::Failed
                    && why.and_then(Value::as_str) == Some("unauthorized")
                {
                    out.push(Out::Event(HarnessEvent::SignedOut));
                }
                out.push(Out::Event(HarnessEvent::TurnCompleted {
                    status,
                    usage,
                    error,
                }));
                out.extend(self.ask_terminals());
                out.extend(self.leftover_steers());
                out
            }
            "thread/goal/updated" => {
                self.goal_active =
                    p.pointer("/goal/status").and_then(Value::as_str) == Some("active");
                let mut out = self.holds();
                out.extend(self.tell_goal());
                out
            }
            "thread/goal/cleared" => {
                self.goal_active = false;
                self.holds()
            }
            "thread/name/updated" => p
                .get("threadName")
                .and_then(Value::as_str)
                .filter(|name| !name.trim().is_empty())
                .map(|name| Out::Event(HarnessEvent::Title(name.to_owned())))
                .into_iter()
                .collect(),
            "error" => {
                let msg = p
                    .pointer("/error/message")
                    .or_else(|| p.get("message"))
                    .and_then(Value::as_str)
                    .unwrap_or("Codex reported an error");
                vec![Out::Event(HarnessEvent::Notice {
                    level: NoticeLevel::Warning,
                    text: msg.to_owned(),
                })]
            }
            _ => vec![],
        }
    }

    /// What the reviewer refused is the person's to allow: Codex goes on
    /// without it meanwhile.
    fn reviewed(&self, p: &Value) -> Vec<Out> {
        let Some(thread) = self.thread_id.as_deref().filter(|_| is_refusal(p)) else {
            return vec![];
        };
        let item = (str_at(p, "/threadId"), str_at(p, "/targetItemId"));
        let step = Step {
            changes: self.changes.get(&item).map(Vec::as_slice),
            sent: self.sent.get(&item),
        };
        let held = held(p, &step, thread).unwrap_or(HarnessEvent::Notice {
            level: NoticeLevel::Warning,
            text: "Codex held back something that can't be shown here whole, so it can't be allowed here"
                .into(),
        });
        vec![Out::Event(held)]
    }

    /// Say what the person allowed. It is about this conversation: another
    /// one that took its place knows nothing of it.
    fn say_allowed(&mut self, allowed: Vec<Value>, thread: &str) -> Vec<Out> {
        if allowed.is_empty() {
            return Vec::new();
        }
        let told = Out::Event(HarnessEvent::ToldAllowed(allowed.clone()));
        let here = |one: &Value| one.get("threadId").and_then(Value::as_str) == Some(thread);
        let (here, elsewhere): (Vec<_>, Vec<_>) = allowed.into_iter().partition(here);
        let void = (!elsewhere.is_empty()).then(|| {
            Out::Event(HarnessEvent::Notice {
                level: NoticeLevel::Warning,
                text: "What you allowed was for the Codex conversation before this one. It may hold it back again."
                    .into(),
            })
        });
        let said = here.into_iter().map(|one| {
            let method = "thread/approveGuardianDeniedAction";
            Out::Send(self.request(Pending::AllowHeld, method, one))
        });
        [told].into_iter().chain(void).chain(said).collect()
    }

    /// Codex asks before a step, or has a question. The person answers every
    /// one of them.
    fn on_server_request(&mut self, method: &str, id: Value, p: &Value) -> Vec<Out> {
        let raw_available: Vec<Value> = p
            .get("availableDecisions")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let had_raw_available = !raw_available.is_empty();
        let is_human_command = method == "item/commandExecution/requestApproval"
            && p.get("kind").and_then(Value::as_str) == Some("humanCommand");
        let resolved_raw_available: Vec<Value> = raw_available
            .iter()
            .map(|entry| {
                if let Some(obj) = entry
                    .get("acceptWithExecpolicyAmendment")
                    .and_then(Value::as_object)
                    && obj.is_empty()
                    && let Some(proposed) = p.get("proposedExecpolicyAmendment")
                {
                    json!({
                        "acceptWithExecpolicyAmendment": {
                            "execpolicy_amendment": proposed
                        }
                    })
                } else {
                    entry.clone()
                }
            })
            .collect();
        let mut available = bounded_available_decisions(
            &resolved_raw_available,
            method == "item/commandExecution/requestApproval" && !is_human_command,
            is_human_command,
        );
        let reason = p
            .get("reason")
            .and_then(Value::as_str)
            .map(|r| clean_display(r, true));
        let mut command = None;
        let mut granted_permissions = None;
        let mut permissions_cut = false;
        // Whether the card has something to say yes to.
        let mut shown = true;
        let (kind, request_kind, title, detail) = match method {
            "item/commandExecution/requestApproval" => {
                let cmd = whole_command(p);
                let mut input = json!({});
                if !cmd.is_empty() {
                    input["command"] = json!(cmd);
                }
                // What a yes allows besides the command itself.
                for key in ["cwd", "networkApprovalContext", "additionalPermissions"] {
                    if let Some(v) = p.get(key).filter(|v| !v.is_null()) {
                        input[key] = v.clone();
                    }
                }
                // Words for a command that runs, not a command.
                if let Some(kind) = p.get("kind").filter(|v| !v.is_null() && **v != "command") {
                    input["kind"] = kind.clone();
                }
                let mut detail =
                    json!({ "tool": "Shell", "input": input, "decision_reason": reason });
                // Populate `command` strictly from validated entries in
                // `available` (never raw unvalidated `proposedExecpolicyAmendment`).
                let validated_exec_amend = available.iter().find_map(|d| {
                    d.pointer("/acceptWithExecpolicyAmendment/execpolicy_amendment")
                        .and_then(Value::as_array)
                        .and_then(|arr| {
                            arr.iter()
                                .map(|v| v.as_str().map(str::to_owned))
                                .collect::<Option<Vec<_>>>()
                        })
                });
                let perm_allow_covers: Vec<String> =
                    available.iter().filter_map(permanent_allow_cover).collect();
                if !has(&available, "acceptForSession") {
                    match perm_allow_covers.as_slice() {
                        [only] => {
                            command = validated_exec_amend;
                            detail["always"] = json!("");
                            detail["covers"] = json!(only);
                        }
                        [] => {}
                        _ => {
                            // Multiple distinct permanent allow amendments: do
                            // not hide or silently pick the first one.
                            available.retain(|d| permanent_allow_cover(d).is_none());
                        }
                    }
                } else {
                    command = validated_exec_amend;
                }
                // About a connection alone, with no command.
                let host = str_at(p, "/networkApprovalContext/host");
                let more = p.get("additionalPermissions").unwrap_or(&Value::Null);
                let title = if !cmd.trim().is_empty() {
                    format!("Shell: {cmd}")
                } else if !host.trim().is_empty() {
                    format!("Network: {host}")
                } else {
                    shown = !says_nothing(more);
                    "More permissions".to_owned()
                };
                (
                    ApprovalKind::Decision,
                    RequestKind::ToolApproval,
                    title,
                    detail,
                )
            }
            "item/fileChange/requestApproval" => {
                let mut input = json!({});
                if let Some(root) = p.get("grantRoot").filter(|v| !v.is_null()) {
                    input["grantRoot"] = root.clone();
                }
                let item = (str_at(p, "/threadId"), str_at(p, "/itemId"));
                let changes = self.changes.get(&item).cloned().unwrap_or_default();
                // Where a file is moved to as well.
                let places = changes
                    .iter()
                    .flat_map(|c| [str_at(c, "/path"), moved_to(c)]);
                let paths: Vec<String> = places.filter(|p| !p.is_empty()).collect();
                shown = paths.iter().any(|path| !path.trim().is_empty());
                let title = match paths.as_slice() {
                    [] => String::new(),
                    [one] => one.clone(),
                    [first, rest @ ..] => format!("{first} +{} more", rest.len()),
                };
                match paths.as_slice() {
                    [] => {}
                    [one] => input["file_path"] = json!(one),
                    all => input["files"] = json!(all),
                }
                let removes = removed_by(&changes);
                if !removes.is_empty() {
                    input["removes"] = json!(removes);
                }
                let mut detail =
                    json!({ "tool": "Edit", "input": input, "decision_reason": reason });
                if !changes.is_empty() {
                    detail["diff"] = json!(changes_text(&changes).text);
                }
                (
                    ApprovalKind::Decision,
                    RequestKind::FileChangeApproval,
                    format!("Edit: {title}"),
                    detail,
                )
            }
            "mcpServer/elicitation/request"
                if p.pointer("/_meta/codex_approval_kind")
                    .and_then(Value::as_str)
                    == Some("mcp_tool_call") =>
            {
                let server = p.get("serverName").and_then(Value::as_str).unwrap_or("mcp");
                let tool = p.pointer("/_meta/tool_name").and_then(Value::as_str);
                let params = p
                    .pointer("/_meta/tool_params")
                    .cloned()
                    .unwrap_or(json!({}));
                let words = p.get("message").unwrap_or(&Value::Null);
                shown = tool.is_some() || !says_nothing(&params) || !says_nothing(words);
                let tool = tool.unwrap_or("tool");
                (
                    ApprovalKind::McpTool,
                    RequestKind::ToolApproval,
                    format!("MCP: {server} · {tool}"),
                    json!({ "tool": format!("mcp__{server}__{tool}"), "input": params,
                            "decision_reason": p.get("message") }),
                )
            }
            "item/tool/requestUserInput" => {
                let questions = user_input_questions(p);
                let first = questions
                    .first()
                    .map(|q| q.question.clone())
                    .unwrap_or_default();
                (
                    ApprovalKind::UserInput,
                    RequestKind::Question,
                    format!("Question: {first}"),
                    json!({ "questions": questions }),
                )
            }
            "item/permissions/requestApproval" => {
                let Some(granted) = sanitized_permissions(p.get("permissions")) else {
                    return vec![Out::Send(json!({
                        "id": id,
                        "result": { "permissions": {}, "scope": "turn" }
                    }))];
                };
                let raw_bytes = serde_json::to_vec(&granted).map_or(usize::MAX, |b| b.len());
                let full_lines = format_permission_grants(&granted);
                permissions_cut = raw_bytes > MAX_GRANT_JSON_BYTES
                    || full_lines.chars().count() > MAX_GRANT_LINES_CHARS;
                let title = permissions_title(&granted).to_owned();
                let mut detail = json!({
                    "tool": "Permissions",
                    "grant_lines": if permissions_cut {
                        let mut capped: String =
                            full_lines.chars().take(MAX_GRANT_LINES_CHARS).collect();
                        capped.push_str("\n…");
                        capped
                    } else {
                        full_lines
                    },
                    "is_cut": permissions_cut,
                    "goes_further": true,
                    "decision_reason": reason,
                });
                if !permissions_cut {
                    detail["input"] = granted.clone();
                    granted_permissions = Some(granted);
                }
                (
                    ApprovalKind::Permissions,
                    RequestKind::ToolApproval,
                    title,
                    detail,
                )
            }
            "mcpServer/elicitation/request" => {
                // Real MCP form elicitations aren't supported yet: decline.
                return vec![Out::Send(
                    json!({ "id": id, "result": { "action": "decline" } }),
                )];
            }
            _ => {
                // Questions, MCP elicitations, auth refresh… aren't supported yet;
                // answer so Codex never blocks waiting.
                return vec![Out::Send(json!({
                    "id": id,
                    "error": { "code": -32601, "message": format!("Agentloft does not handle {method} yet") }
                }))];
            }
        };
        let mut options = match kind {
            ApprovalKind::Decision => {
                decision_options(&available, had_raw_available, is_human_command)
            }
            ApprovalKind::Permissions if permissions_cut => vec![DecisionKind::Deny],
            ApprovalKind::Permissions => vec![
                DecisionKind::AllowOnce,
                DecisionKind::AllowSession,
                DecisionKind::Deny,
            ],
            _ => vec![
                DecisionKind::AllowOnce,
                DecisionKind::Deny,
                DecisionKind::DenyAndStop,
            ],
        };
        if kind == ApprovalKind::McpTool {
            options.insert(1, DecisionKind::AllowSession);
        }
        let open = OpenApproval {
            kind,
            rpc_id: id.clone(),
            available,
            had_raw_available,
            is_human_command,
            command,
            granted_permissions,
            permissions_cut,
        };
        if !shown {
            return vec![
                Self::answer(open, DecisionKind::Deny, None),
                Out::Event(HarnessEvent::Notice {
                    level: NoticeLevel::Warning,
                    text: "Codex asked for approval of something it didn't show, so it was refused"
                        .into(),
                }),
            ];
        }
        let native_id = match self.approvals.add(&id_string(&id), open) {
            Ok(name) => name,
            // Codex uses the id of one that is still open (this answers
            // both), or has too many open.
            Err(refused) => {
                let mut out = vec![Out::Send(json!({
                    "id": id,
                    "error": { "code": -32600, "message": "This request could not be shown to the user" }
                }))];
                out.extend(refused.open.map(|(native_id, _)| {
                    self.answered(&native_id);
                    Out::Event(HarnessEvent::RequestResolved { native_id })
                }));
                return out;
            }
        };
        let related_item = p.get("itemId").and_then(Value::as_str).map(str::to_owned);
        if let Some(command) = related_item.as_ref().and_then(|i| self.commands.get_mut(i)) {
            command.asked = Some(native_id.clone());
        }
        vec![Out::Event(HarnessEvent::RequestOpened {
            native_id,
            kind: request_kind,
            title,
            detail,
            options,
            related_item,
        })]
    }
}

fn id_string(id: &Value) -> String {
    match id {
        Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

pub(crate) fn str_at(v: &Value, pointer: &str) -> String {
    let text = v.pointer(pointer).and_then(Value::as_str);
    text.unwrap_or_default().to_owned()
}

/// What a file change does, file by file; long ones cut, which is said.
pub(crate) struct ChangesText {
    pub text: String,
    pub is_cut: bool,
}

pub(crate) fn changes_text(changes: &[Value]) -> ChangesText {
    const MAX: usize = 20_000;
    let mut out = String::new();
    for c in changes {
        let kind = str_at(c, "/kind/type");
        out.push_str(&format!("{kind} {}", str_at(c, "/path")));
        let to = moved_to(c);
        if !to.is_empty() {
            out.push_str(&format!(" → {to}"));
        }
        out.push_str(&format!("\n{}\n", str_at(c, "/diff").trim_end()));
    }
    let all = out.chars().count();
    let is_cut = all > MAX;
    if is_cut {
        out = out.chars().take(MAX).collect();
        out.push_str(&format!("\n… ({} more characters)", all - MAX));
    }
    ChangesText {
        text: out.trim_end().to_owned(),
        is_cut,
    }
}

/// Where a file change moves its file; nothing if it doesn't.
/// What is gone from its place after `changes`: a yes to edits is none to
/// that. (And so is what doesn't say which file it is about.)
pub(crate) fn removed_by(changes: &[Value]) -> Vec<String> {
    let is_gone = |c: &&Value| {
        let kinds = [str_at(c, "/kind/type"), str_at(c, "/kind")];
        kinds.iter().any(|kind| kind == "delete")
            || !moved_to(c).is_empty()
            || str_at(c, "/path").is_empty()
    };
    let gone = changes.iter().filter(is_gone);
    gone.map(|c| str_at(c, "/path")).collect()
}

fn moved_to(change: &Value) -> String {
    let names = ["/kind/move_path", "/kind/movePath"];
    let places = names.iter().map(|name| str_at(change, name));
    places
        .into_iter()
        .find(|to| !to.is_empty())
        .unwrap_or_default()
}

fn delta(p: &Value, channel: DeltaChannel) -> Vec<Out> {
    let (Some(item), Some(text)) = (
        p.get("itemId").and_then(Value::as_str),
        p.get("delta").and_then(Value::as_str),
    ) else {
        return vec![];
    };
    if text.is_empty() {
        return vec![];
    }
    vec![Out::Event(HarnessEvent::ItemDelta {
        native_id: item.to_owned(),
        channel,
        text: text.to_owned(),
    })]
}

/// The command `v` is about, whole: what the login shell Codex wraps it in is
/// given (`/bin/zsh -lc "echo 'a b'"` is `echo 'a b'`). Only when that is all
/// there is, else the line as it came. `commandActions` is Codex's short form
/// for display and leaves parts out.
pub(crate) fn whole_command(v: &Value) -> String {
    let raw = v.get("command").and_then(Value::as_str).unwrap_or_default();
    // No more of a long line than it takes to know.
    let words: Vec<String> = shlex::Shlex::new(raw).take(4).collect();
    if let [shell, flag, script] = words.as_slice()
        // From elsewhere, the person had better see which one it is.
        && ["", "/bin/", "/usr/bin/"].iter().any(|dir| {
            let name = shell.strip_prefix(dir);
            matches!(name, Some("bash" | "zsh" | "sh"))
        })
        && flag == "-lc"
        // Codex put it together so; a comment, say, would be lost.
        && shlex::try_join(words.iter().map(String::as_str)).is_ok_and(|line| line == raw)
    {
        return script.clone();
    }
    raw.to_owned()
}

/// A command in few words: what Codex says it does, else all of it.
fn display_command(item: &Value) -> String {
    let actions: Vec<&str> = item
        .get("commandActions")
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(|x| x.get("command").and_then(Value::as_str))
                .collect()
        })
        .unwrap_or_default();
    if actions.is_empty() {
        whole_command(item)
    } else {
        actions.join(" && ")
    }
}

fn change_paths(item: &Value, cwd: &str) -> Vec<String> {
    item.get("changes")
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(|c| c.get("path").and_then(Value::as_str))
                .map(|p| {
                    p.strip_prefix(&format!("{}/", cwd.trim_end_matches('/')))
                        .unwrap_or(p)
                        .to_owned()
                })
                .collect()
        })
        .unwrap_or_default()
}

/// Collapse line breaks and excess whitespace into a single-line title.
fn one_line(text: &str, max_chars: usize) -> String {
    let mut out = String::new();
    let mut count = 0;
    let mut space = false;
    for c in text.chars() {
        if c.is_whitespace() {
            if !out.is_empty() {
                space = true;
            }
            continue;
        }
        if count + usize::from(space) >= max_chars {
            out.push('…');
            break;
        }
        if space {
            out.push(' ');
            count += 1;
            space = false;
        }
        out.push(c);
        count += 1;
    }
    out
}

fn tool_body(item: &Value, cwd: &str) -> Option<ItemBody> {
    let tool = |tool: &str, kind: ToolKind, title: String, input: Value| ItemBody::ToolCall {
        tool: tool.to_owned(),
        tool_kind: kind,
        title,
        input,
        output: None,
        is_error: false,
        images: Vec::new(),
    };
    Some(match item.get("type").and_then(Value::as_str)? {
        "commandExecution" => tool(
            "Shell",
            ToolKind::Command,
            one_line(&display_command(item), 200),
            json!({ "command": whole_command(item) }),
        ),
        "fileChange" => {
            let paths = change_paths(item, cwd);
            let first = paths.first().cloned().unwrap_or_default();
            let title = match paths.len() {
                0 => "files".to_owned(),
                1 => first.clone(),
                n => format!("{first} +{} more", n - 1),
            };
            tool(
                "Edit",
                ToolKind::FileChange,
                title,
                json!({ "file_path": first, "paths": paths }),
            )
        }
        "mcpToolCall" => {
            let server = item.get("server").and_then(Value::as_str).unwrap_or("mcp");
            let name = item.get("tool").and_then(Value::as_str).unwrap_or("tool");
            let full = format!("mcp__{server}__{name}");
            tool(
                &full,
                ToolKind::Mcp,
                full.clone(),
                item.get("arguments").cloned().unwrap_or(json!({})),
            )
        }
        "dynamicToolCall" => {
            let name = item.get("tool").and_then(Value::as_str).unwrap_or("tool");
            tool(
                name,
                ToolKind::Other,
                name.to_owned(),
                item.get("arguments").cloned().unwrap_or(json!({})),
            )
        }
        "webSearch" => {
            let q = item
                .get("query")
                .and_then(Value::as_str)
                .unwrap_or_default();
            tool(
                "WebSearch",
                ToolKind::Search,
                q.to_owned(),
                json!({ "query": q }),
            )
        }
        "collabAgentToolCall" => {
            let prompt = item
                .get("prompt")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let title: String = prompt
                .lines()
                .next()
                .unwrap_or("Subagent")
                .chars()
                .take(80)
                .collect();
            tool(
                "Agent",
                ToolKind::Subagent,
                title,
                json!({ "prompt": prompt, "description": prompt }),
            )
        }
        "imageView" => {
            let path = item.get("path").and_then(Value::as_str).unwrap_or_default();
            tool(
                "ViewImage",
                ToolKind::FileRead,
                path.to_owned(),
                json!({ "file_path": path }),
            )
        }
        _ => return None,
    })
}

/// `item/tool/requestUserInput`'s questions in canonical form.
fn user_input_questions(p: &Value) -> Vec<Question> {
    let text = |v: &Value, k: &str| {
        v.get(k)
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned()
    };
    p.get("questions")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .map(|q| {
            let options: Vec<QuestionOption> = q
                .get("options")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .map(|o| QuestionOption {
                    label: text(o, "label"),
                    description: text(o, "description"),
                })
                .collect();
            let flag = |k: &str| q.get(k).and_then(Value::as_bool).unwrap_or(false);
            Question {
                id: text(q, "id"),
                header: text(q, "header"),
                question: text(q, "question"),
                multi_select: false,
                // No options: the answer can only be typed.
                allow_other: flag("isOther") || options.is_empty(),
                secret: flag("isSecret"),
                options,
            }
        })
        .collect()
}

fn item_started(item: &Value, cwd: &str) -> Option<HarnessEvent> {
    let id = item.get("id").and_then(Value::as_str)?.to_owned();
    let body = match item.get("type").and_then(Value::as_str)? {
        "agentMessage" => ItemBody::AssistantMessage {
            text: String::new(),
        },
        "reasoning" | "plan" => ItemBody::Reasoning {
            text: String::new(),
        },
        "contextCompaction" => ItemBody::Notice {
            level: NoticeLevel::Info,
            text: "Compacting the conversation…".into(),
        },
        _ => tool_body(item, cwd)?,
    };
    Some(HarnessEvent::ItemStarted {
        native_id: id,
        body,
        parent: None,
    })
}

fn item_completed(item: &Value, cwd: &str) -> Option<HarnessEvent> {
    let id = item.get("id").and_then(Value::as_str)?.to_owned();
    let kind = item.get("type").and_then(Value::as_str)?;
    let status_str = item.get("status").and_then(Value::as_str);
    let status = match status_str {
        Some("failed") => ItemStatus::Failed,
        Some("declined") => ItemStatus::Declined,
        _ => ItemStatus::Completed,
    };
    let (body, tool_result) = match kind {
        "agentMessage" => (
            Some(ItemBody::AssistantMessage {
                text: item
                    .get("text")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned(),
            }),
            None,
        ),
        "reasoning" => {
            let parts = |k: &str| {
                item.get(k)
                    .and_then(Value::as_array)
                    .map(|a| {
                        a.iter()
                            .filter_map(Value::as_str)
                            .collect::<Vec<_>>()
                            .join("\n\n")
                    })
                    .unwrap_or_default()
            };
            let summary = parts("summary");
            let text = if summary.is_empty() {
                parts("content")
            } else {
                summary
            };
            (Some(ItemBody::Reasoning { text }), None)
        }
        "plan" => (
            Some(ItemBody::Reasoning {
                text: item
                    .get("text")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned(),
            }),
            None,
        ),
        "commandExecution" => {
            let exit = item.get("exitCode").and_then(Value::as_i64);
            let output = item
                .get("aggregatedOutput")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned();
            (
                None,
                Some(ToolResult {
                    output,
                    is_error: exit.is_some_and(|c| c != 0),
                    images: Vec::new(),
                }),
            )
        }
        "fileChange" => {
            let diff = item
                .get("changes")
                .and_then(Value::as_array)
                .map(|a| {
                    a.iter()
                        .filter_map(|c| c.get("diff").and_then(Value::as_str))
                        .collect::<Vec<_>>()
                        .join("\n")
                })
                .unwrap_or_default();
            (
                None,
                Some(ToolResult {
                    output: diff,
                    is_error: false,
                    images: Vec::new(),
                }),
            )
        }
        "mcpToolCall" => {
            let failed = item.get("error").is_some_and(|e| !e.is_null());
            let output = if failed {
                item.pointer("/error/message")
                    .and_then(Value::as_str)
                    .unwrap_or("failed")
                    .to_owned()
            } else {
                item.pointer("/result/content")
                    .and_then(Value::as_array)
                    .map(|a| {
                        a.iter()
                            .filter_map(|c| c.get("text").and_then(Value::as_str))
                            .collect::<Vec<_>>()
                            .join("\n")
                    })
                    .unwrap_or_default()
            };
            // Pictures it answered with (a screenshot): MCP image blocks.
            let images = item
                .pointer("/result/content")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(loft_harness::ToolImage::from_block)
                .collect();
            (
                None,
                Some(ToolResult {
                    output,
                    is_error: failed,
                    images,
                }),
            )
        }
        "userMessage" | "hookPrompt" => return None,
        _ => {
            let _ = cwd;
            (None, None)
        }
    };
    let status = match (&tool_result, status) {
        (Some(r), ItemStatus::Completed) if r.is_error => ItemStatus::Failed,
        (_, s) => s,
    };
    Some(HarnessEvent::ItemCompleted {
        native_id: id,
        body,
        tool_result,
        status,
    })
}

fn mcp_action(decision: DecisionKind) -> Value {
    match decision {
        DecisionKind::AllowOnce => json!({ "action": "accept", "content": {} }),
        DecisionKind::AllowSession => {
            json!({ "action": "accept", "content": {}, "_meta": { "persist": "session" } })
        }
        DecisionKind::Deny => json!({ "action": "decline" }),
        DecisionKind::DenyAndStop => json!({ "action": "cancel" }),
    }
}

fn has(available: &[Value], name: &str) -> bool {
    available
        .iter()
        .any(|d| d.as_str() == Some(name) || d.get(name).is_some())
}

fn is_valid_fs_entry(raw: &Value) -> bool {
    let Some(obj) = raw.as_object() else {
        return false;
    };
    if obj.keys().any(|k| !matches!(k.as_str(), "access" | "path")) {
        return false;
    }
    if !matches!(
        obj.get("access").and_then(Value::as_str),
        Some("read" | "write" | "deny")
    ) {
        return false;
    }
    let Some(path) = obj.get("path").and_then(Value::as_object) else {
        return false;
    };
    match path.get("type").and_then(Value::as_str) {
        Some("path") => {
            path.keys().all(|k| matches!(k.as_str(), "type" | "path"))
                && path
                    .get("path")
                    .and_then(Value::as_str)
                    .is_some_and(|s| !s.is_empty())
        }
        Some("glob_pattern") => {
            path.keys()
                .all(|k| matches!(k.as_str(), "type" | "pattern"))
                && path
                    .get("pattern")
                    .and_then(Value::as_str)
                    .is_some_and(|s| !s.is_empty())
        }
        Some("special") => {
            if path.keys().any(|k| !matches!(k.as_str(), "type" | "value")) {
                return false;
            }
            let Some(val) = path.get("value").and_then(Value::as_object) else {
                return false;
            };
            if val
                .keys()
                .any(|k| !matches!(k.as_str(), "kind" | "subpath"))
            {
                return false;
            }
            if !val
                .get("kind")
                .and_then(Value::as_str)
                .is_some_and(|s| !s.is_empty())
            {
                return false;
            }
            match val.get("subpath") {
                None | Some(Value::Null) | Some(Value::String(_)) => true,
                Some(_) => false,
            }
        }
        _ => false,
    }
}

/// Keeps only schema-valid keys and element types of a Codex
/// `RequestPermissionProfile`.
pub fn sanitized_permissions(raw: Option<&Value>) -> Option<Value> {
    let dict = raw?.as_object()?;
    let mut out = serde_json::Map::new();
    if dict
        .get("network")
        .and_then(|n| n.get("enabled"))
        .and_then(Value::as_bool)
        == Some(true)
    {
        out.insert("network".into(), json!({ "enabled": true }));
    }
    if let Some(fs) = dict.get("fileSystem").and_then(Value::as_object) {
        let mut clean_fs = serde_json::Map::new();
        for key in ["read", "write"] {
            if let Some(list) = fs.get(key).and_then(Value::as_array)
                && !list.is_empty()
                && list
                    .iter()
                    .all(|v| v.as_str().is_some_and(|s| !s.is_empty()))
            {
                clean_fs.insert(key.into(), Value::Array(list.clone()));
            }
        }
        if let Some(entries) = fs.get("entries").and_then(Value::as_array)
            && !entries.is_empty()
            && entries.iter().all(is_valid_fs_entry)
        {
            clean_fs.insert("entries".into(), Value::Array(entries.clone()));
        }
        if let Some(depth) = fs
            .get("globScanMaxDepth")
            .and_then(Value::as_u64)
            .filter(|n| *n >= 1)
        {
            clean_fs.insert("globScanMaxDepth".into(), json!(depth));
        }
        if clean_fs.contains_key("read")
            || clean_fs.contains_key("write")
            || clean_fs.contains_key("entries")
        {
            out.insert("fileSystem".into(), Value::Object(clean_fs));
        }
    }
    (!out.is_empty()).then_some(Value::Object(out))
}

fn format_entry_path(raw: Option<&Value>) -> String {
    let Some(path) = raw.and_then(Value::as_object) else {
        return String::new();
    };
    match path.get("type").and_then(Value::as_str) {
        Some("path") => path
            .get("path")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned(),
        Some("glob_pattern") => path
            .get("pattern")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned(),
        Some("special") => {
            let Some(val) = path.get("value").and_then(Value::as_object) else {
                return String::new();
            };
            let kind = val.get("kind").and_then(Value::as_str).unwrap_or_default();
            match val.get("subpath").and_then(Value::as_str) {
                Some(sub) if !sub.is_empty() => format!("{kind}: {sub}"),
                _ => kind.to_owned(),
            }
        }
        _ => String::new(),
    }
}

/// Formats a sanitized Codex `RequestPermissionProfile` in full with bidi and
/// control characters stripped.
pub fn format_permission_grants(granted: &Value) -> String {
    let mut lines = Vec::new();
    if granted.pointer("/network/enabled").and_then(Value::as_bool) == Some(true) {
        lines.push("Network: enabled".to_owned());
    }
    if let Some(fs) = granted.get("fileSystem").and_then(Value::as_object) {
        for (key, label) in [("read", "Read"), ("write", "Write")] {
            for item in fs
                .get(key)
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
            {
                lines.push(format!("{label}: {}", clean_display(item, false)));
            }
        }
        for entry in fs
            .get("entries")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            let access = clean_display(
                entry
                    .get("access")
                    .and_then(Value::as_str)
                    .unwrap_or("access"),
                false,
            );
            let target = clean_display(&format_entry_path(entry.get("path")), false);
            lines.push(format!("Entry ({access}): {target}"));
        }
        if let Some(depth) = fs
            .get("globScanMaxDepth")
            .and_then(Value::as_u64)
            .filter(|n| *n >= 1)
        {
            lines.push(format!("Glob scan max depth: {depth}"));
        }
    }
    lines.join("\n")
}

fn permissions_title(granted: &Value) -> &'static str {
    let wants_network = granted.pointer("/network/enabled").and_then(Value::as_bool) == Some(true);
    let wants_files = granted.get("fileSystem").is_some();
    match (wants_files, wants_network) {
        (true, true) => "Allow file and network access",
        (false, true) => "Allow network access",
        (true, false) => "Allow file access",
        (false, false) => "More access",
    }
}

/// Describes the permanent rule an allow amendment entry would create.
fn permanent_allow_cover(entry: &Value) -> Option<String> {
    if let Some(parts) = entry
        .pointer("/acceptWithExecpolicyAmendment/execpolicy_amendment")
        .and_then(Value::as_array)
        .and_then(|arr| arr.iter().map(Value::as_str).collect::<Option<Vec<_>>>())
        .filter(|parts| !parts.is_empty())
    {
        let joined = clean_display(&parts.join(" "), false);
        return Some(format!("every command that starts with: {joined}"));
    }
    if let Some(rule) = entry
        .pointer("/applyNetworkPolicyAmendment/network_policy_amendment")
        .and_then(Value::as_object)
        && rule.get("action").and_then(Value::as_str) == Some("allow")
        && let Some(host) = rule.get("host").and_then(Value::as_str)
    {
        let host = clean_display(host, false);
        return Some(format!("network access to {host}"));
    }
    None
}

/// Validates and bounds Codex's `availableDecisions` list: caps non-reject
/// options at `MAX_APPROVAL_DECISIONS`, never drops `decline`/`cancel`, and
/// skips amendments whose labels exceed `MAX_AMENDMENT_LABEL_CHARS` or contain
/// control/bidi characters (never truncating remembered rules). Network
/// `action: "deny"` amendments are skipped until a distinct permanent-deny
/// decision exists so they are never conflated with one-time `Deny`.
pub fn bounded_available_decisions(
    raw: &[Value],
    allow_amendments: bool,
    is_human_command: bool,
) -> Vec<Value> {
    if raw.is_empty() {
        return Vec::new();
    }
    let mut out = Vec::new();
    let mut non_reject = 0usize;
    let mut seen_accept = false;
    let mut seen_decline = false;
    let mut seen_cancel = false;
    for entry in raw {
        if let Some(word) = entry.as_str() {
            match word {
                "accept"
                    if (!is_human_command || !seen_accept)
                        && non_reject < MAX_APPROVAL_DECISIONS =>
                {
                    seen_accept = true;
                    non_reject += 1;
                    out.push(json!("accept"));
                }
                "acceptForSession" if !is_human_command && non_reject < MAX_APPROVAL_DECISIONS => {
                    non_reject += 1;
                    out.push(json!("acceptForSession"));
                }
                "decline" if !seen_decline => {
                    seen_decline = true;
                    out.push(json!("decline"));
                }
                "cancel" if !seen_cancel => {
                    seen_cancel = true;
                    out.push(json!("cancel"));
                }
                _ => {}
            }
        } else if allow_amendments && !is_human_command && entry.is_object() {
            if let Some(prefix) = entry
                .pointer("/acceptWithExecpolicyAmendment/execpolicy_amendment")
                .and_then(Value::as_array)
                && !prefix.is_empty()
                && non_reject < MAX_APPROVAL_DECISIONS
                && let Some(parts) = prefix
                    .iter()
                    .map(|v| v.as_str().filter(|s| !s.is_empty()))
                    .collect::<Option<Vec<_>>>()
            {
                let joined = parts.join(" ");
                let label = format!("Allow and remember \"{joined}\"");
                if clean_display(&joined, false) == joined
                    && label.chars().count() <= MAX_AMENDMENT_LABEL_CHARS
                {
                    non_reject += 1;
                    out.push(json!({
                        "acceptWithExecpolicyAmendment": { "execpolicy_amendment": parts }
                    }));
                }
            } else if let Some(rule) = entry
                .pointer("/applyNetworkPolicyAmendment/network_policy_amendment")
                .and_then(Value::as_object)
                && rule.get("action").and_then(Value::as_str) == Some("allow")
                && let Some(host) = rule
                    .get("host")
                    .and_then(Value::as_str)
                    .filter(|h| !h.is_empty())
                && non_reject < MAX_APPROVAL_DECISIONS
            {
                let label = format!("Always allow {host}");
                if clean_display(host, false) == host
                    && label.chars().count() <= MAX_AMENDMENT_LABEL_CHARS
                {
                    non_reject += 1;
                    out.push(json!({
                        "applyNetworkPolicyAmendment": {
                            "network_policy_amendment": { "action": "allow", "host": host }
                        }
                    }));
                }
            }
        }
    }
    out
}

/// Which canonical options to offer, from Codex's `availableDecisions`.
/// When the server sent a non-empty list and every entry was filtered out,
/// fail closed with decline-only. A `humanCommand` never offers `AllowSession`.
fn decision_options(
    available: &[Value],
    had_raw_available: bool,
    is_human_command: bool,
) -> Vec<DecisionKind> {
    if available.is_empty() {
        return if had_raw_available {
            vec![DecisionKind::Deny]
        } else if is_human_command {
            vec![
                DecisionKind::AllowOnce,
                DecisionKind::Deny,
                DecisionKind::DenyAndStop,
            ]
        } else {
            vec![
                DecisionKind::AllowOnce,
                DecisionKind::AllowSession,
                DecisionKind::Deny,
                DecisionKind::DenyAndStop,
            ]
        };
    }
    let mut out = Vec::new();
    if has(available, "accept") {
        out.push(DecisionKind::AllowOnce);
    }
    if !is_human_command
        && (has(available, "acceptForSession")
            || has(available, "acceptWithExecpolicyAmendment")
            || available.iter().any(|d| {
                d.pointer("/applyNetworkPolicyAmendment/network_policy_amendment/action")
                    .and_then(Value::as_str)
                    == Some("allow")
            }))
    {
        out.push(DecisionKind::AllowSession);
    }
    if has(available, "decline") {
        out.push(DecisionKind::Deny);
    }
    if has(available, "cancel") {
        out.push(DecisionKind::DenyAndStop);
    }
    out
}

/// The `decision` value Codex expects for a canonical choice.
fn decision_value(
    decision: DecisionKind,
    available: &[Value],
    amendment: Option<&[String]>,
    had_raw_available: bool,
    is_human_command: bool,
) -> Value {
    if available.is_empty() && had_raw_available {
        return json!("decline");
    }
    if is_human_command && decision == DecisionKind::AllowSession {
        return json!("decline");
    }
    match decision {
        DecisionKind::AllowOnce => json!("accept"),
        DecisionKind::AllowSession => {
            if available.is_empty() || has(available, "acceptForSession") {
                json!("acceptForSession")
            } else if let Some(exact) = available.iter().find(|d| {
                if let Some(cmd) = amendment {
                    d.pointer("/acceptWithExecpolicyAmendment/execpolicy_amendment")
                        .and_then(Value::as_array)
                        .and_then(|arr| arr.iter().map(Value::as_str).collect::<Option<Vec<_>>>())
                        .is_some_and(|parts| {
                            parts.len() == cmd.len()
                                && parts.iter().zip(cmd).all(|(a, b)| *a == b.as_str())
                        })
                } else {
                    permanent_allow_cover(d).is_some()
                }
            }) {
                exact.clone()
            } else {
                json!("accept")
            }
        }
        DecisionKind::Deny => {
            if available.is_empty() || has(available, "decline") {
                json!("decline")
            } else {
                json!("cancel")
            }
        }
        DecisionKind::DenyAndStop => json!("cancel"),
    }
}

/// thread/start: (approvalPolicy, sandbox mode).
fn thread_policy(mode: PermissionMode) -> (&'static str, &'static str) {
    match mode {
        PermissionMode::ReadOnly => ("untrusted", "read-only"),
        PermissionMode::AskAll => ("untrusted", "workspace-write"),
        PermissionMode::AcceptEdits | PermissionMode::Auto => ("on-request", "workspace-write"),
        PermissionMode::FullAccess => ("never", "danger-full-access"),
    }
}

/// turn/start: (approvalPolicy, sandboxPolicy).
fn turn_policy(mode: PermissionMode) -> (Value, Value) {
    let (approval, sandbox) = thread_policy(mode);
    let policy = match sandbox {
        "read-only" => json!({ "type": "readOnly" }),
        "danger-full-access" => json!({ "type": "dangerFullAccess" }),
        _ => json!({ "type": "workspaceWrite" }),
    };
    (json!(approval), policy)
}

/// Codex asks when it wants out of the profile that was picked; with full
/// access there is nothing to ask for.
fn profile_approval(mode: PermissionMode) -> &'static str {
    match mode {
        PermissionMode::FullAccess => "never",
        _ => "on-request",
    }
}

/// Who answers what Codex asks: the person, but for its automatic mode, where
/// Codex looks at it by itself. It keeps the last one it had, so it is said
/// with every mode.
fn own_reviewer(own: &Value) -> Value {
    let reviewer = own.get("approvalsReviewer").filter(|r| !r.is_null());
    // Codex would stay with the last one it was told.
    reviewer.cloned().unwrap_or_else(|| json!("user"))
}

fn reviewer(mode: PermissionMode) -> &'static str {
    match mode {
        PermissionMode::Auto => "auto_review",
        _ => "user",
    }
}

/// `permissionProfile/list` result → picker entries (without those an
/// administrator doesn't allow). The person's own profiles are among them:
/// how much those allow isn't known.
pub fn modes(result: &Value) -> Vec<loft_protocol::ModeInfo> {
    let listed = result["data"].as_array().into_iter().flatten();
    let known = |id: &str, name: &str, what: &str, level| loft_protocol::ModeInfo {
        id: Some(id.to_owned()),
        name: name.to_owned(),
        description: Some(what.to_owned()),
        level: Some(level),
        ..Default::default()
    };
    loft_harness::modes::tidy(
        listed
            .filter(|p| p["allowed"].as_bool() != Some(false))
            .filter_map(|p| Some((p["id"].as_str()?, p)))
            .flat_map(|(id, p)| match id {
                ":read-only" => vec![known(
                    id,
                    "Read only",
                    "Asks before any change",
                    PermissionMode::ReadOnly,
                )],
                WORKSPACE => vec![
                    known(
                        ASK_FOR_APPROVAL,
                        "Ask for approval",
                        "Works in its folder, asks you for the rest",
                        PermissionMode::AcceptEdits,
                    ),
                    known(
                        id,
                        "Auto",
                        "Works in its folder, Codex checks the rest",
                        PermissionMode::Auto,
                    ),
                ],
                ":danger-full-access" => vec![known(
                    id,
                    "Full access",
                    "Everything on this computer, never asks",
                    PermissionMode::FullAccess,
                )],
                own => vec![loft_protocol::ModeInfo {
                    id: Some(own.to_owned()),
                    description: p["description"].as_str().map(str::to_owned),
                    ..Default::default()
                }],
            }),
    )
}

/// Codex's profile for work in the thread's folder. Two of the modes in its
/// own `/permissions` are this one: "Approve for me", here Auto, where its
/// reviewer looks at what goes beyond the folder, and "Ask for approval",
/// where the person does. So the second needs an id of our own.
const WORKSPACE: &str = ":workspace";
const ASK_FOR_APPROVAL: &str = ":workspace/ask";

/// Whether the mode `id` is one of Codex's own that a sandbox can say. One it
/// brings along later goes by its id, as the person's do.
fn is_codexs(id: &str) -> bool {
    matches!(
        id,
        ":read-only" | WORKSPACE | ASK_FOR_APPROVAL | ":danger-full-access"
    )
}

fn warns(text: String) -> Out {
    Out::Event(HarnessEvent::Notice {
        level: NoticeLevel::Warning,
        text,
    })
}

/// The profile Codex says it is in, unless a sandbox says as much.
fn active_profile(answer: &Value) -> Option<&str> {
    let id = answer.pointer("/activePermissionProfile/id")?.as_str()?;
    Some(id).filter(|id| !is_codexs(id))
}

/// The modes of a Codex too old to list its profiles: what it is told with a
/// sandbox and when to ask.
pub fn usual_modes() -> Vec<loft_protocol::ModeInfo> {
    use PermissionMode::*;
    [ReadOnly, AskAll, AcceptEdits, Auto, FullAccess]
        .map(|level| loft_protocol::ModeInfo {
            name: loft_harness::modes::level_name(level).into(),
            level: Some(level),
            ..Default::default()
        })
        .into()
}

/// `model/list` result → picker entries (hidden models left out).
pub fn models(result: &Value) -> Vec<loft_protocol::ModelInfo> {
    result["data"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|m| !m["hidden"].as_bool().unwrap_or(false))
        .filter_map(|m| {
            let id = m["id"].as_str().or_else(|| m["model"].as_str())?;
            Some(loft_protocol::ModelInfo {
                id: id.to_owned(),
                display_name: m["displayName"].as_str().unwrap_or(id).to_owned(),
                description: m["description"].as_str().map(str::to_owned),
                is_default: m["isDefault"].as_bool().unwrap_or(false),
                efforts: m["supportedReasoningEfforts"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|e| e["reasoningEffort"].as_str().map(str::to_owned))
                    .collect(),
                default_effort: m["defaultReasoningEffort"].as_str().map(str::to_owned),
                service_tiers: {
                    let mut seen_tiers = HashSet::new();
                    m["serviceTiers"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(|tier| {
                            let tid = tier["id"].as_str().filter(|s| !s.is_empty())?;
                            if !seen_tiers.insert(tid.to_owned()) {
                                return None;
                            }
                            let name = clean_display(tier["name"].as_str().unwrap_or(tid), false);
                            let desc = tier["description"]
                                .as_str()
                                .map(|d| clean_display(d, false))
                                .filter(|d| !d.is_empty());
                            Some(loft_protocol::ServiceTierInfo {
                                id: tid.to_owned(),
                                name: if name.is_empty() {
                                    tid.to_owned()
                                } else {
                                    name
                                },
                                description: desc,
                            })
                        })
                        .take(MAX_SERVICE_TIERS)
                        .collect()
                },
                default_service_tier: m["defaultServiceTier"]
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned),
                ..Default::default()
            })
        })
        .collect()
}

/// When a used-up plan can be used again: every window that is full has
/// to reset first, so the latest of them (unknown if any is, or if none
/// is full).
fn limit_resets_at(limits: Option<&Value>) -> Option<i64> {
    let limits = limits?;
    let full: Vec<Option<i64>> = ["primary", "secondary"]
        .iter()
        .filter_map(|k| limits.get(*k).filter(|w| !w.is_null()))
        .filter(|w| w.get("usedPercent").and_then(Value::as_f64).unwrap_or(0.) >= 100.)
        .map(|w| w.get("resetsAt").and_then(Value::as_i64).filter(|s| *s > 0))
        .collect();
    let all = full.into_iter().collect::<Option<Vec<i64>>>()?;
    // Seconds since the epoch.
    all.into_iter().max().map(|s| s.saturating_mul(1000))
}

#[cfg(test)]
mod tests {
    use super::*;
    use loft_protocol::LeftOut;
    use loft_protocol::Tokens;

    #[test]
    fn an_mcp_screenshot_keeps_its_picture() {
        // An MCP tool's result is MCP content: text and image blocks.
        let item = json!({
            "type": "mcpToolCall", "id": "m1", "server": "agentloft",
            "tool": "browser_screenshot", "status": "completed",
            "result": {"content": [
                {"type": "text", "text": "tab 1"},
                {"type": "image", "data": "iVBORw0KGgo=", "mimeType": "image/png"},
                {"type": "image", "data": "PHN2Zz4=", "mimeType": "image/svg+xml"}
            ]}
        });
        let Some(HarnessEvent::ItemCompleted {
            tool_result: Some(result),
            ..
        }) = item_completed(&item, "/repo")
        else {
            panic!("the call completes");
        };
        assert_eq!(result.output, "tab 1");
        // Only the kinds agents take as pictures.
        assert_eq!(
            result.images,
            vec![loft_harness::ToolImage {
                mime: "image/png".into(),
                data: "iVBORw0KGgo=".into()
            }]
        );
    }

    #[test]
    fn token_usage_says_how_full_the_context_is() {
        // codex-cli 0.167.0: the last step's tokens fill a 475k window.
        let mut t = Translator::new("/tmp/probe".into(), None, None, None);
        let mut out = t.start_turn("x");
        for line in include_str!("../fixtures/0.167.0-turn-with-approvals.jsonl").lines() {
            out.extend(t.on_line(line));
        }
        let used: Vec<ContextUse> = events(&out)
            .into_iter()
            .filter_map(|e| match e {
                HarnessEvent::ContextUsed(c) => Some(*c),
                _ => None,
            })
            .collect();
        assert_eq!(
            used,
            [
                ContextUse {
                    tokens: 16_931,
                    window: Some(475_000)
                },
                ContextUse {
                    tokens: 17_043,
                    window: Some(475_000)
                },
            ]
        );
    }

    #[test]
    fn a_turn_the_plan_limit_ends_says_so_and_when_it_resets() {
        // Shapes from codex-cli 0.167.1's app-server schema (`TurnError`,
        // `RateLimitSnapshot`).
        let limit_of = |out: &[Out]| {
            events(out).into_iter().find_map(|e| match e {
                HarnessEvent::LimitReached(hit) => Some(*hit),
                _ => None,
            })
        };
        let failed = |info: &str| {
            format!(
                r#"{{"method":"turn/completed","params":{{"turn":{{"id":"T","status":"failed","error":{{"message":"You've hit your usage limit.","codexErrorInfo":{info}}}}}}}}}"#
            )
        };
        let limits = |primary: (u32, i64), secondary: (u32, i64)| {
            format!(
                r#"{{"method":"account/rateLimits/updated","params":{{"rateLimits":{{"primary":{{"usedPercent":{},"resetsAt":{},"windowDurationMins":300}},"secondary":{{"usedPercent":{},"resetsAt":{},"windowDurationMins":10080}}}}}}}}"#,
                primary.0, primary.1, secondary.0, secondary.1
            )
        };
        let mut t = Translator::new("/tmp/probe".into(), None, None, None);
        // Only the five-hour window is full: its reset is the one to wait for.
        let mut out = t.start_turn("x");
        out.extend(t.on_line(&limits((100, 1_800_000_000), (40, 1_800_500_000))));
        out.extend(t.on_line(&failed(r#""usageLimitExceeded""#)));
        assert_eq!(
            limit_of(&out).unwrap().resets_at_ms,
            Some(1_800_000_000_000)
        );
        // Both full: the later.
        let mut out = t.start_turn("x");
        out.extend(t.on_line(&limits((100, 1_800_000_000), (100, 1_800_500_000))));
        out.extend(t.on_line(&failed(r#""usageLimitExceeded""#)));
        assert_eq!(
            limit_of(&out).unwrap().resets_at_ms,
            Some(1_800_500_000_000)
        );
        // Nothing reported as full: a limit, reset unknown.
        let mut out = t.start_turn("x");
        out.extend(t.on_line(&limits((20, 1_800_000_000), (40, 1_800_500_000))));
        out.extend(t.on_line(&failed(r#""rateLimitExceeded""#)));
        assert_eq!(limit_of(&out).unwrap().resets_at_ms, None);
        // Another failure isn't a limit, full window or not.
        let mut out = t.start_turn("x");
        out.extend(t.on_line(&limits((100, 1_800_000_000), (40, 1_800_500_000))));
        out.extend(t.on_line(&failed(r#""serverOverloaded""#)));
        out.extend(t.on_line(&failed(
            r#"{"httpConnectionFailed":{"httpStatusCode":502}}"#,
        )));
        assert_eq!(limit_of(&out), None);
    }

    #[test]
    fn recorded_subagents_replay_as_cards() {
        // codex-cli 0.167.0: two subagents (`subAgentActivity`), each in its
        // own thread, then a summary on the main thread.
        let mut t = Translator::new("/tmp/probe".into(), None, None, None);
        t.thread_id = Some("01a1c31c-a89e-7623-93a9-60eed70424c7".into());
        let mut out = t.start_turn("x");
        for line in include_str!("../fixtures/0.167.0-subagents.jsonl").lines() {
            out.extend(t.on_line(line));
        }
        let evs = events(&out);
        let cards: Vec<(&String, &String)> = evs
            .iter()
            .filter_map(|e| match e {
                HarnessEvent::ItemStarted {
                    native_id,
                    body:
                        ItemBody::ToolCall {
                            tool_kind: ToolKind::Subagent,
                            title,
                            ..
                        },
                    ..
                } => Some((native_id, title)),
                _ => None,
            })
            .collect();
        let titles: Vec<&str> = cards.iter().map(|c| c.1.as_str()).collect();
        assert_eq!(titles, ["Count files", "List functions"]);
        for (card, _) in &cards {
            // Each card got its agent's steps and was completed.
            assert!(evs.iter().any(
                |e| matches!(e, HarnessEvent::ItemStarted { parent: Some(p), .. } if p == *card)
            ));
            assert!(evs.iter().any(
                |e| matches!(e, HarnessEvent::ItemCompleted { native_id, .. } if native_id == *card)
            ));
        }
        // Nothing of theirs reached the main timeline, and only the main
        // turn completed.
        let top_messages = evs
            .iter()
            .filter(|e| {
                matches!(
                    e,
                    HarnessEvent::ItemStarted {
                        body: ItemBody::AssistantMessage { .. },
                        parent: None,
                        ..
                    }
                )
            })
            .count();
        assert_eq!(top_messages, 2);
        let turns = evs
            .iter()
            .filter(|e| matches!(e, HarnessEvent::TurnCompleted { .. }))
            .count();
        assert_eq!(turns, 1);
    }

    #[test]
    fn codex_subagents_get_their_own_card_with_their_steps() {
        let mut t = Translator::new("/w".into(), None, None, None);
        t.thread_id = Some("T".into());
        let note = |method: &str, params: serde_json::Value| {
            serde_json::json!({ "method": method, "params": params }).to_string()
        };
        let collab = |status: &str,
                      tool: &str,
                      receivers: serde_json::Value,
                      states: serde_json::Value| {
            serde_json::json!({ "type": "collabAgentToolCall", "id": format!("c-{tool}"), "tool": tool,
                "status": status, "senderThreadId": "T", "receiverThreadIds": receivers,
                "agentsStates": states, "prompt": "Map the crates\nthen report" })
        };
        // The spawn call: a card titled from its prompt, still running when
        // Codex reports the call done.
        let out = t.on_line(&note("item/started", serde_json::json!({ "threadId": "T", "item": collab("inProgress", "spawnAgent", serde_json::json!([]), serde_json::json!({})) })));
        assert!(
            matches!(events(&out).as_slice(), [HarnessEvent::ItemStarted { native_id, body: ItemBody::ToolCall { tool_kind: ToolKind::Subagent, title, .. }, parent: None }]
            if native_id == "c-spawnAgent" && title == "Map the crates")
        );
        let out = t.on_line(&note("item/completed", serde_json::json!({ "threadId": "T", "item": collab("completed", "spawnAgent", serde_json::json!(["S"]), serde_json::json!({})) })));
        assert!(events(&out).is_empty(), "{out:?}");
        // The agent's own steps belong to the card, not the main timeline.
        let out = t.on_line(&note("item/started", serde_json::json!({ "threadId": "S", "item": { "type": "commandExecution", "id": "i1", "command": "ls" } })));
        assert!(
            matches!(events(&out).as_slice(), [HarnessEvent::ItemStarted { native_id, parent: Some(p), .. }]
            if native_id == "S:i1" && p == "c-spawnAgent")
        );
        let out = t.on_line(&note(
            "turn/started",
            serde_json::json!({ "threadId": "S", "turn": { "id": "x" } }),
        ));
        assert!(out.is_empty());
        // Waiting names the agent.
        let out = t.on_line(&note("item/started", serde_json::json!({ "threadId": "T", "item": collab("inProgress", "wait", serde_json::json!(["S"]), serde_json::json!({})) })));
        assert!(
            matches!(events(&out).as_slice(), [HarnessEvent::ItemStarted { body: ItemBody::ToolCall { tool, title, .. }, .. }]
            if tool == "Wait for agents" && title == "“Map the crates”")
        );
        t.on_line(&note("item/completed", serde_json::json!({ "threadId": "S", "item": { "type": "agentMessage", "id": "i2", "text": "Five crates." } })));
        // Its turn ending completes the card with its reply.
        let out = t.on_line(&note(
            "turn/completed",
            serde_json::json!({ "threadId": "S", "turn": { "id": "x", "status": "completed" } }),
        ));
        assert!(
            matches!(events(&out).as_slice(), [HarnessEvent::ItemCompleted { native_id, tool_result: Some(r), status: ItemStatus::Completed, .. }]
            if native_id == "c-spawnAgent" && r.output == "Five crates.")
        );
        // A thread nobody spawned is ignored.
        assert!(t.on_line(&note("item/started", serde_json::json!({ "threadId": "Z", "item": { "type": "agentMessage", "id": "q" } }))).is_empty());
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
    fn model_list_skips_hidden() {
        let result = serde_json::json!({"data": [
            {"id": "gpt-6.1-sol", "displayName": "GPT-6.1-Sol", "isDefault": true, "hidden": false,
             "description": "Latest workhorse model for coding and everyday work."},
            {"id": "internal", "displayName": "Internal", "hidden": true},
        ]});
        let models = models(&result);
        assert_eq!(models.len(), 1);
        assert_eq!(models[0].display_name, "GPT-6.1-Sol");
        assert!(models[0].is_default);
    }

    #[test]
    fn fork_through_an_earlier_turn() {
        let mut t = Translator::new("/tmp/wt".into(), None, None, None);
        t.own = Some(OwnConfig::default());
        t.fork_from = Some("parent-thread".into());
        t.fork_at = Some("turn-1".into());
        t.initialize();
        let out = t.on_line(r#"{"id":1,"result":{}}"#);
        let Out::Send(fork) = &out[1] else { panic!() };
        assert_eq!(fork["method"], "thread/fork");
        assert_eq!(fork["params"]["lastTurnId"], "turn-1");
    }

    #[test]
    fn turn_completion_reports_the_turn_id() {
        let mut t = Translator::new("/tmp/probe".into(), None, None, None);
        t.thread_id = Some("T".into());
        t.start_turn("x");
        let out = t.on_line(
            r#"{"method":"turn/completed","params":{"turn":{"id":"turn-9","status":"completed"}}}"#,
        );
        assert!(events(&out).iter().any(
            |e| matches!(e, HarnessEvent::TurnMarker { native_turn } if native_turn == "turn-9")
        ));
    }

    #[test]
    fn fork_opens_thread_fork_and_says_when_it_cannot() {
        let forks = |answer: &str| {
            let mut t = Translator::new("/tmp/wt".into(), None, None, None);
            t.own = Some(OwnConfig::default());
            t.fork_from = Some("parent-thread".into());
            t.initialize();
            let out = t.on_line(r#"{"id":1,"result":{}}"#);
            let Out::Send(fork) = &out[1] else { panic!() };
            assert_eq!(fork["method"], "thread/fork");
            assert_eq!(fork["params"]["threadId"], "parent-thread");
            assert_eq!(fork["params"]["cwd"], "/tmp/wt");
            let id = &fork["id"];
            t.on_line(&format!(r#"{{"id":{id},{answer}}}"#))
        };
        // The fork's own id becomes the session id.
        let out = forks(r#""result":{"thread":{"id":"child"}}"#);
        assert!(matches!(
            events(&out)[0],
            HarnessEvent::SessionReady { native_session_id, .. } if native_session_id == "child"
        ));
        // The chat it is from is gone: nothing else is begun by itself.
        let out = forks(r#""error":{"message":"no rollout found for thread id 1"}"#);
        assert!(matches!(
            &out[..],
            [Out::Event(HarnessEvent::LostChat { .. })]
        ));
    }

    #[test]
    fn a_session_says_what_pays_for_it() {
        use loft_protocol::Pay;
        let pays = |out: &[Out]| -> Vec<Option<Pay>> {
            let all = events(out).into_iter();
            let all = all.filter_map(|event| match event {
                HarnessEvent::Pays(pay) => Some(pay.clone()),
                _ => None,
            });
            all.collect()
        };
        let plan = json!({"type": "chatgpt", "planType": "plus"});
        let key = json!({"type": "apiKey"});
        let own = Some("openai");
        for (provider, account, pay) in [
            (own, &plan, Pay::plan("plus")),
            (own, &key, Some(Pay::api_key().saved_in("Codex"))),
            (own, &Value::Null, None),
            (Some("ollama"), &key, None),
        ] {
            let mut t = Translator::new("/tmp/wt".into(), None, None, None);
            t.own = Some(OwnConfig::default());
            t.initialize();
            // Before there is a session nothing is asked.
            let changed = r#"{"method":"account/updated","params":{"authMode":"chatgpt"}}"#;
            assert!(sent_to(&t.on_line(changed), "account/read").is_empty());
            let out = t.on_line(r#"{"id":1,"result":{}}"#);
            let start = sent_to(&out, "thread/start")[0]["id"].clone();
            let ready =
                json!({"id": start, "result": {"thread": {"id": "T"}, "modelProvider": provider}});
            let mut out = t.on_line(&ready.to_string());
            // Said at the start, and again once somebody signs in.
            for _ in 0..2 {
                let asked = sent_to(&out, "account/read");
                assert_eq!(asked.len(), 1);
                let answer = json!({"id": asked[0]["id"], "result": {"account": account,
                    "requiresOpenaiAuth": true}});
                assert_eq!(
                    pays(&t.on_line(&answer.to_string())),
                    std::slice::from_ref(&pay)
                );
                out = t.on_line(changed);
            }
        }
    }

    #[test]
    fn effort_rides_on_turn_start() {
        let mut t = Translator::new("/tmp/probe".into(), None, None, None);
        t.thread_id = Some("T1".into());
        let Out::Send(turn) = t.start_turn("x").pop().unwrap() else {
            panic!()
        };
        assert!(turn["params"].get("effort").is_none(), "model default");
        t.effort = Some("high".into());
        let Out::Send(turn) = t.start_turn("y").pop().unwrap() else {
            panic!()
        };
        assert_eq!(turn["params"]["effort"], "high");
    }

    #[test]
    fn model_list_carries_efforts() {
        let models = models(&json!({"data": [{
            "id": "gpt-6", "displayName": "GPT-6", "isDefault": true, "hidden": false,
            "defaultReasoningEffort": "medium",
            "supportedReasoningEfforts": [
                {"reasoningEffort": "low", "description": "Fast"},
                {"reasoningEffort": "medium", "description": "Balanced"}
            ]
        }]}));
        assert_eq!(models[0].efforts, ["low", "medium"]);
        assert_eq!(models[0].default_effort.as_deref(), Some("medium"));
    }

    #[test]
    fn codex_is_told_nothing_of_ours_unless_asked() {
        let started = |note: Option<&str>, resume: Option<&str>, fork: Option<&str>| {
            let mut t = Translator::new("/w".into(), None, None, resume.map(str::to_owned));
            t.fork_from = fork.map(str::to_owned);
            t.standing_note = note.map(str::to_owned);
            t.initialize();
            let out = t.on_line(r#"{"id":1,"result":{}}"#);
            let Out::Send(asks) = &out[1] else { panic!() };
            assert_eq!(asks["method"], "config/read");
            let out = t.on_line(r#"{"id":2,"result":{"config":{}}}"#);
            let Some(Out::Send(start)) = out.last() else {
                panic!()
            };
            (start["method"].clone(), start["params"].clone())
        };
        for (resume, fork, method) in [
            (None, None, "thread/start"),
            (Some("T"), None, "thread/resume"),
            (None, Some("T"), "thread/fork"),
        ] {
            let (called, params) = started(None, resume, fork);
            assert_eq!(called, method);
            // Not where a conversation ran before.
            assert_eq!(params["cwd"], "/w");
            // Nor which mode to run in, unless one was picked.
            assert!(params.get("approvalPolicy").is_none(), "{params}");
            assert!(params.get("developerInstructions").is_none(), "{params}");
            let (_, params) = started(Some("Be brief."), resume, fork);
            assert_eq!(params["developerInstructions"], "Be brief.");
        }
    }

    /// What is asked of Codex until the conversation is open, when each
    /// question is answered with what `answers` has for it.
    fn opens(t: &mut Translator, answers: impl Fn(&str) -> Value) -> (Vec<Value>, Vec<String>) {
        let (mut asked, mut said) = (Vec::new(), Vec::new());
        let mut next = Some(t.initialize());
        while let Some(request) = next.take() {
            let method = request["method"].as_str().unwrap().to_owned();
            if method.starts_with("thread/") {
                asked.push(request);
                break;
            }
            let mut answer = answers(&method);
            answer["id"] = request["id"].clone();
            asked.push(request);
            for out in t.on_line(&answer.to_string()) {
                match out {
                    Out::Send(v) if v.get("id").is_some() => next = Some(v),
                    Out::Event(HarnessEvent::Notice { text, .. }) => said.push(text),
                    _ => {}
                }
            }
        }
        (asked, said)
    }

    #[test]
    fn what_the_person_gave_a_project_is_said_before_the_conversation_opens() {
        let translator = |resume: Option<&str>, fork: Option<&str>| {
            let mut t = Translator::new("/w".into(), None, None, resume.map(str::to_owned));
            t.fork_from = fork.map(str::to_owned);
            t.standing_note = Some("The note.".into());
            t.given = Given {
                has_new_folders: false,
                without: LeftOut::of_servers(["one", "gone"]),
                plugins: Vec::new(),
                instructions: Some(given::Instructions {
                    text: "Use tabs.".into(),
                    file: None,
                }),
                folders: vec!["/docs".into()],
                skills: Some(given::Skills {
                    root: "/copy".into(),
                    folder: "/copy/.agents/skills".into(),
                }),
            };
            t
        };
        let methods = |asked: &[Value]| -> Vec<String> {
            let all = asked
                .iter()
                .map(|a| a["method"].as_str().unwrap().to_owned());
            all.collect()
        };
        let fine = |method: &str| match method {
            "config/read" => {
                let ours = json!({ "mcp_servers": { "agentloft": { "command": "us" } } });
                let flags = json!({ "name": { "type": "sessionFlags" }, "config": ours });
                let file = json!({ "name": { "type": "user" },
                    "config": { "mcp_servers": { "one": {}, "two": {} } } });
                json!({ "result": { "layers": [flags, file],
                    "config": { "developer_instructions": "Mine.",
                        "mcp_servers": { "one": {}, "two": {}, "agentloft": {} } } } })
            }
            _ => json!({ "result": {} }),
        };
        for (resume, fork, method) in [
            (None, None, "thread/start"),
            (Some("T"), None, "thread/resume"),
            (None, Some("T"), "thread/fork"),
        ] {
            let mut t = translator(resume, fork);
            let (asked, said) = opens(&mut t, fine);
            assert_eq!(
                methods(&asked),
                ["initialize", "skills/extraRoots/set", "config/read", method]
            );
            assert_eq!(said, [""; 0]);
            assert_eq!(
                asked[1]["params"],
                json!({ "extraRoots": ["/copy/.agents/skills"] })
            );
            let params = &asked[3]["params"];
            assert_eq!(params["runtimeWorkspaceRoots"], json!(["/w", "/docs"]));
            assert_eq!(
                params["developerInstructions"],
                "The note.\n\nUse tabs.\n\nMine."
            );
            // Only of those it has: it would refuse the conversation. And
            // with what it was started with, which is gone else.
            let servers = json!({ "agentloft": { "command": "us" }, "one": { "enabled": false } });
            assert_eq!(params["config"], json!({ "mcp_servers": servers }));

            // A Codex that can't: it opens all the same, and that is said as
            // it begins. The person's own words are never written over.
            let mut t = translator(resume, fork);
            let error = |_: &str| json!({ "error": { "code": -32601, "message": "no" } });
            let refuses = |method: &str| match method {
                "initialize" => json!({ "result": {} }),
                method => error(method),
            };
            let (asked, said) = opens(&mut t, refuses);
            let params = &asked[3]["params"];
            assert!(params.get("developerInstructions").is_none(), "{params}");
            assert!(params.get("config").is_none(), "{params}");
            assert_eq!(said.len(), if resume.is_none() { 3 } else { 1 }, "{said:?}");
        }
        // One that goes on keeps no folder that was taken away.
        let mut t = Translator::new("/w".into(), None, None, Some("T".into()));
        let (asked, _) = opens(&mut t, fine);
        assert_eq!(asked[2]["params"]["runtimeWorkspaceRoots"], json!(["/w"]));
        let mut t = Translator::new("/w".into(), None, None, None);
        let (asked, _) = opens(&mut t, fine);
        assert!(asked[2]["params"].get("runtimeWorkspaceRoots").is_none());
        // Their own words stay Codex's to say.
        assert!(asked[2]["params"].get("developerInstructions").is_none());
    }

    #[test]
    fn handshake_then_thread_then_queued_turn() {
        let mut t = Translator::new("/tmp/probe".into(), None, None, None);
        t.own = Some(OwnConfig::default());
        let init = t.initialize();
        assert_eq!(init["method"], "initialize");
        // The prompt arrives before the thread exists → queued.
        let out = t.start_turn("hi");
        assert!(matches!(events(&out)[0], HarnessEvent::TurnStarted));
        assert_eq!(out.len(), 1);
        let out = t.on_line(r#"{"id":1,"result":{}}"#);
        let Out::Send(initialized) = &out[0] else {
            panic!()
        };
        assert_eq!(initialized["method"], "initialized");
        let Out::Send(start) = &out[1] else { panic!() };
        assert_eq!(start["method"], "thread/start");
        assert_eq!(start["params"]["cwd"], "/tmp/probe");
        assert!(
            start["params"].get("approvalPolicy").is_none(),
            "harness default"
        );
        assert!(start["params"].get("developerInstructions").is_none());
        let out = t.on_line(r#"{"id":2,"result":{"thread":{"id":"T1"}}}"#);
        assert!(
            matches!(events(&out)[0], HarnessEvent::SessionReady { native_session_id, .. } if native_session_id == "T1")
        );
        let Out::Send(turn) = out.last().unwrap() else {
            panic!()
        };
        assert_eq!(turn["method"], "turn/start");
        assert_eq!(turn["params"]["input"][0]["text"], "hi");
    }

    #[test]
    fn recorded_turn_replays_with_approvals() {
        let mut t = Translator::new("/tmp/probe".into(), None, None, None);
        t.thread_id = Some("01a1bf23-3d1c-7520-a69a-e0dcaad7294a".into());
        t.is_new = true;
        let mut out = t.start_turn("x");
        let mut approvals = 0;
        for line in include_str!("../fixtures/0.167.0-turn-with-approvals.jsonl").lines() {
            let produced = t.on_line(line);
            for o in &produced {
                if let Out::Event(HarnessEvent::RequestOpened {
                    native_id,
                    options,
                    title,
                    ..
                }) = o
                {
                    approvals += 1;
                    assert!(title.starts_with("Shell: "), "{title}");
                    // Codex offered accept / execpolicy amendment / cancel.
                    assert_eq!(
                        options,
                        &vec![
                            DecisionKind::AllowOnce,
                            DecisionKind::AllowSession,
                            DecisionKind::DenyAndStop
                        ]
                    );
                    let reply = t.respond(native_id, DecisionKind::AllowOnce, None);
                    let Out::Send(v) = &reply[0] else { panic!() };
                    assert_eq!(v["result"]["decision"], "accept");
                    out.extend(reply);
                }
            }
            out.extend(produced);
        }
        assert_eq!(approvals, 2);
        let evs = events(&out);
        let text: String = evs
            .iter()
            .filter_map(|e| match e {
                HarnessEvent::ItemDelta {
                    channel: DeltaChannel::Text,
                    text,
                    ..
                } => Some(text.as_str()),
                _ => None,
            })
            .collect();
        assert!(text.contains("a.txt"), "{text}");
        let shells = evs
            .iter()
            .filter(|e| matches!(e, HarnessEvent::ItemStarted { body: ItemBody::ToolCall { tool, .. }, .. } if tool == "Shell"))
            .count();
        assert_eq!(shells, 2);
        match evs.last().unwrap() {
            HarnessEvent::TurnCompleted { status, usage, .. } => {
                assert_eq!(*status, TurnStatus::Completed);
                let u = usage.as_ref().expect("usage");
                assert!(u.duration_ms.is_some());
                // Both of the turn's steps, not the last alone.
                let all = Tokens {
                    total: 33_974,
                    cache_read: Some(13_568),
                    cache_write: Some(0),
                    new_input: Some(33_885 - 13_568),
                    answer: Some(89),
                    ..Tokens::default()
                };
                assert_eq!(u.reply.as_ref(), Some(&all));
                let whole = u.whole.as_ref().unwrap();
                assert_eq!((whole.tokens.as_ref(), whole.cost_usd), (Some(&all), None));
            }
            other => panic!("{other:?}"),
        }
    }

    /// Codex counts the whole thread: a turn's are what that gained.
    #[test]
    fn a_turn_used_what_the_thread_s_count_gained() {
        let counted = |total: u64| {
            json!({"method": "thread/tokenUsage/updated", "params": {"threadId": "T",
                "tokenUsage": {"total": {"totalTokens": total, "inputTokens": total - 1,
                    "outputTokens": 1}, "last": {"totalTokens": 1}}}})
            .to_string()
        };
        let started = r#"{"method":"turn/started","params":{"threadId":"T","turn":{"id":"1"}}}"#;
        let ended = r#"{"method":"turn/completed","params":{"threadId":"T","turn":{"id":"1","status":"completed"}}}"#;
        let used = |t: &mut Translator, counts: &[u64]| {
            let mut out = t.start_turn("x");
            out.extend(t.on_line(started));
            for total in counts {
                out.extend(t.on_line(&counted(*total)));
            }
            out.extend(t.on_line(ended));
            let used = events(&out).into_iter().find_map(|e| match e {
                HarnessEvent::TurnCompleted { usage, .. } => Some(usage.clone()),
                _ => None,
            });
            let usage = used.expect("the turn ends")?;
            let whole = usage.whole.and_then(|w| w.tokens).map(|t| t.total);
            Some((usage.reply.map(|t| t.total), whole))
        };
        let open = |resume: Option<&str>| {
            let mut t = Translator::new("/tmp".into(), None, None, resume.map(str::to_owned));
            t.own = Some(OwnConfig::default());
            t.initialize();
            t.on_line(r#"{"id":1,"result":{}}"#);
            t.on_line(r#"{"id":2,"result":{"thread":{"id":"T"}}}"#);
            t
        };
        let mut t = open(None);
        assert_eq!(used(&mut t, &[10, 30]), Some((Some(30), Some(30))));
        assert_eq!(used(&mut t, &[70]), Some((Some(40), Some(70))));
        assert_eq!(used(&mut t, &[]), None, "a command of its own");

        // It says where it was when it comes back to a thread.
        let mut t = open(Some("T"));
        t.on_line(&counted(70));
        assert_eq!(used(&mut t, &[90]), Some((Some(20), Some(90))));
        // It doesn't: how much of it was this turn's isn't known.
        let mut t = open(Some("T"));
        assert_eq!(used(&mut t, &[90]), Some((None, Some(90))));
        assert_eq!(used(&mut t, &[95]), Some((Some(5), Some(95))));
    }

    #[test]
    fn decisions_follow_available_list() {
        let avail = vec![json!("accept"), json!("decline"), json!("cancel")];
        assert_eq!(
            decision_options(&avail, true, false),
            vec![
                DecisionKind::AllowOnce,
                DecisionKind::Deny,
                DecisionKind::DenyAndStop
            ]
        );
        assert_eq!(
            decision_value(DecisionKind::Deny, &avail, None, true, false),
            json!("decline")
        );
        let amend = vec![
            json!("accept"),
            json!({"acceptWithExecpolicyAmendment": {"execpolicy_amendment": ["npm", "test"]}}),
        ];
        let cmd = vec!["npm".to_owned(), "test".to_owned()];
        assert_eq!(
            decision_value(DecisionKind::AllowSession, &amend, Some(&cmd), true, false),
            json!({"acceptWithExecpolicyAmendment": {"execpolicy_amendment": ["npm", "test"]}})
        );
        assert_eq!(
            decision_value(DecisionKind::Deny, &amend, None, true, false),
            json!("cancel")
        );
        // Non-empty raw list whose entries were all filtered out must fail closed.
        assert_eq!(decision_options(&[], true, false), vec![DecisionKind::Deny]);
        assert_eq!(
            decision_value(DecisionKind::AllowSession, &[], None, true, false),
            json!("decline")
        );
        assert_eq!(
            decision_value(DecisionKind::AllowOnce, &[], None, true, false),
            json!("decline")
        );
        // humanCommand with empty/absent availableDecisions never offers or sends AllowSession.
        assert_eq!(
            decision_options(&[], false, true),
            vec![
                DecisionKind::AllowOnce,
                DecisionKind::Deny,
                DecisionKind::DenyAndStop
            ]
        );
        assert_eq!(
            decision_value(DecisionKind::AllowSession, &[], None, false, true),
            json!("decline")
        );
    }

    #[test]
    fn pr518_permissions_decisions_and_service_tiers() {
        // Bidi/control stripping + strict permission profile sanitization.
        let valid = json!({
            "network": { "enabled": true },
            "fileSystem": {
                "read": ["/tmp/\u{202E}secret"],
                "write": ["/tmp/out"],
                "entries": [{ "access": "read", "path": { "type": "glob_pattern", "pattern": "*.rs" } }],
                "globScanMaxDepth": 3
            }
        });
        let clean = sanitized_permissions(Some(&valid)).expect("valid profile");
        let lines = format_permission_grants(&clean);
        assert!(lines.contains("Network: enabled"));
        assert!(!lines.contains('\u{202E}'));
        assert!(lines.contains("Glob scan max depth: 3"));
        assert!(
            sanitized_permissions(Some(&json!({ "network": { "enabled": "true" } }))).is_none()
        );
        assert!(
            sanitized_permissions(Some(&json!({ "fileSystem": { "globScanMaxDepth": 0 } })))
                .is_none()
        );

        // item/permissions/requestApproval round-trip (turn, session, deny).
        let mut t = Translator::new("/w".into(), None, None, None);
        let req = json!({
            "id": 42,
            "method": "item/permissions/requestApproval",
            "params": { "permissions": valid, "reason": "needs\u{202E}access" }
        })
        .to_string();
        let out = t.on_line(&req);
        let native = out
            .iter()
            .find_map(|o| match o {
                Out::Event(HarnessEvent::RequestOpened {
                    native_id,
                    detail,
                    options,
                    ..
                }) => {
                    assert_eq!(detail["is_cut"], json!(false));
                    assert!(
                        !detail["decision_reason"]
                            .as_str()
                            .unwrap()
                            .contains('\u{202E}')
                    );
                    assert_eq!(
                        options,
                        &vec![
                            DecisionKind::AllowOnce,
                            DecisionKind::AllowSession,
                            DecisionKind::Deny
                        ]
                    );
                    Some(native_id.clone())
                }
                _ => None,
            })
            .expect("RequestOpened");
        let reply = t.respond(&native, DecisionKind::AllowSession, None);
        assert!(reply.iter().any(|o| matches!(
            o,
            Out::Send(v) if v["result"]["scope"] == "session" && v["result"]["permissions"]["network"]["enabled"] == true
        )));

        // Cut grant profile is decline-only and returns empty permissions.
        let huge_paths: Vec<String> = (0..1000)
            .map(|i| format!("/very/long/path/number/{i}/file.txt"))
            .collect();
        let cut_req = json!({
            "id": 43,
            "method": "item/permissions/requestApproval",
            "params": { "permissions": { "fileSystem": { "read": huge_paths } } }
        })
        .to_string();
        let cut_out = t.on_line(&cut_req);
        let cut_native = cut_out
            .iter()
            .find_map(|o| match o {
                Out::Event(HarnessEvent::RequestOpened {
                    native_id,
                    detail,
                    options,
                    ..
                }) => {
                    assert_eq!(detail["is_cut"], json!(true));
                    assert!(detail.get("input").is_none());
                    assert!(
                        detail["grant_lines"].as_str().unwrap().chars().count()
                            <= MAX_GRANT_LINES_CHARS + 2
                    );
                    assert_eq!(options, &vec![DecisionKind::Deny]);
                    Some(native_id.clone())
                }
                _ => None,
            })
            .expect("cut RequestOpened");
        let forced = t.respond(&cut_native, DecisionKind::AllowOnce, None);
        assert!(forced.iter().any(|o| matches!(
            o,
            Out::Send(v) if v["result"]["permissions"] == json!({}) && v["result"]["scope"] == "turn"
        )));

        // bounded_available_decisions: cap non-reject at 16, keep decline/cancel,
        // skip overlong amendments instead of truncating, skip deny network
        // amendments, and round-trip allow network amendment.
        let mut many: Vec<Value> = (0..20)
            .map(|i| json!({"applyNetworkPolicyAmendment": {"network_policy_amendment": {"action": "allow", "host": format!("h{i}.example")}}}))
            .collect();
        many.push(
            json!({"applyNetworkPolicyAmendment": {"network_policy_amendment": {"action": "deny", "host": "bad.example"}}}),
        );
        many.push(
            json!({"acceptWithExecpolicyAmendment": {"execpolicy_amendment": ["x".repeat(100)]}}),
        );
        many.push(json!("decline"));
        many.push(json!("cancel"));
        let bounded = bounded_available_decisions(&many, true, false);
        assert!(bounded.iter().any(|v| v == "decline"));
        assert!(bounded.iter().any(|v| v == "cancel"));
        assert!(bounded.iter().all(|v| {
            v.pointer("/applyNetworkPolicyAmendment/network_policy_amendment/action")
                .and_then(Value::as_str)
                != Some("deny")
        }));
        assert_eq!(
            bounded
                .iter()
                .filter(|v| v.get("applyNetworkPolicyAmendment").is_some())
                .count(),
            MAX_APPROVAL_DECISIONS
        );
        assert!(
            bounded
                .iter()
                .all(|v| v.get("acceptWithExecpolicyAmendment").is_none())
        );
        let net_avail = vec![
            json!({"applyNetworkPolicyAmendment": {"network_policy_amendment": {"action": "allow", "host": "api.example"}}}),
        ];
        assert_eq!(
            decision_value(DecisionKind::AllowSession, &net_avail, None, true, false),
            net_avail[0]
        );
        // Unvalidated proposedExecpolicyAmendment must never override a validated network allow amendment.
        let mut t_net = Translator::new("/w".into(), None, None, None);
        let net_req = json!({
            "id": 77,
            "method": "item/commandExecution/requestApproval",
            "params": {
                "command": "curl https://api.example",
                "proposedExecpolicyAmendment": ["x".repeat(100)],
                "availableDecisions": ["accept", net_avail[0].clone(), "decline"]
            }
        })
        .to_string();
        let net_out = t_net.on_line(&net_req);
        let net_native = net_out
            .iter()
            .find_map(|o| match o {
                Out::Event(HarnessEvent::RequestOpened {
                    native_id,
                    detail,
                    options,
                    ..
                }) => {
                    assert_eq!(detail["always"], json!(""));
                    assert_eq!(detail["covers"], json!("network access to api.example"));
                    assert!(options.contains(&DecisionKind::AllowSession));
                    Some(native_id.clone())
                }
                _ => None,
            })
            .expect("net RequestOpened");
        let net_reply = t_net.respond(&net_native, DecisionKind::AllowSession, None);
        assert!(net_reply.iter().any(|o| matches!(
            o,
            Out::Send(v) if v["result"]["decision"] == net_avail[0]
        )));
        // Multiple distinct permanent allow amendments must not hide or silently pick one.
        let mut t_multi = Translator::new("/w".into(), None, None, None);
        let multi_req = json!({
            "id": 78,
            "method": "item/commandExecution/requestApproval",
            "params": {
                "command": "curl https://a.example",
                "availableDecisions": [
                    "accept",
                    {"applyNetworkPolicyAmendment": {"network_policy_amendment": {"action": "allow", "host": "a.example"}}},
                    {"applyNetworkPolicyAmendment": {"network_policy_amendment": {"action": "allow", "host": "b.example"}}},
                    "decline"
                ]
            }
        })
        .to_string();
        let multi_out = t_multi.on_line(&multi_req);
        assert!(multi_out.iter().any(|o| matches!(
            o,
            Out::Event(HarnessEvent::RequestOpened { options, .. })
                if !options.contains(&DecisionKind::AllowSession)
                    && options.contains(&DecisionKind::AllowOnce)
                    && options.contains(&DecisionKind::Deny)
        )));
        // All-filtered non-empty availableDecisions must fail closed (decline-only).
        let mut t_closed = Translator::new("/w".into(), None, None, None);
        let closed_req = json!({
            "id": 79,
            "method": "item/commandExecution/requestApproval",
            "params": {
                "command": "echo hi",
                "availableDecisions": [
                    {"acceptWithExecpolicyAmendment": {"execpolicy_amendment": ["x".repeat(100)]}}
                ]
            }
        })
        .to_string();
        let closed_out = t_closed.on_line(&closed_req);
        assert!(closed_out.iter().any(|o| matches!(
            o,
            Out::Event(HarnessEvent::RequestOpened { options, .. })
                if options == &vec![DecisionKind::Deny]
        )));
        // clean_display strips LS/PS and ZW/BOM in single-line mode.
        assert_eq!(
            clean_display("a\u{2028}b\u{2029}c\u{200B}\u{FEFF}d", false),
            "abcd"
        );
        // humanCommand blocks acceptForSession and amendments.
        let human = bounded_available_decisions(
            &[
                json!("accept"),
                json!("acceptForSession"),
                net_avail[0].clone(),
                json!("decline"),
            ],
            false,
            true,
        );
        assert_eq!(human, vec![json!("accept"), json!("decline")]);
        // humanCommand with absent or empty availableDecisions must never offer
        // AllowSession or send acceptForSession.
        for (id, params) in [
            (80, json!({ "command": "ls", "kind": "humanCommand" })),
            (
                81,
                json!({ "command": "ls", "kind": "humanCommand", "availableDecisions": [] }),
            ),
        ] {
            let mut t_human = Translator::new("/w".into(), None, None, None);
            let req = json!({
                "id": id,
                "method": "item/commandExecution/requestApproval",
                "params": params,
            })
            .to_string();
            let out = t_human.on_line(&req);
            let native = out
                .iter()
                .find_map(|o| match o {
                    Out::Event(HarnessEvent::RequestOpened {
                        native_id, options, ..
                    }) => {
                        assert_eq!(
                            options,
                            &vec![
                                DecisionKind::AllowOnce,
                                DecisionKind::Deny,
                                DecisionKind::DenyAndStop
                            ],
                            "humanCommand id={id}"
                        );
                        Some(native_id.clone())
                    }
                    _ => None,
                })
                .expect("humanCommand RequestOpened");
            let forced = t_human.respond(&native, DecisionKind::AllowSession, None);
            assert!(
                forced.iter().any(|o| matches!(
                    o,
                    Out::Send(v) if v["result"]["decision"] == json!("decline")
                )),
                "humanCommand id={id} must decline forced AllowSession: {forced:?}"
            );
        }

        // Live serviceTiers parsed from model/list + sticky tier reset on model switch.
        let list = json!({
            "data": [{
                "id": "gpt-fast",
                "displayName": "GPT Fast",
                "defaultServiceTier": "priority",
                "serviceTiers": [
                    { "id": "priority", "name": "Fast\u{202E}", "description": "Lower latency" },
                    { "id": "priority", "name": "Duplicate" }
                ]
            }]
        });
        let parsed = models(&list);
        assert_eq!(parsed[0].service_tiers.len(), 1);
        assert_eq!(parsed[0].service_tiers[0].name, "Fast");
        assert_eq!(parsed[0].default_service_tier.as_deref(), Some("priority"));

        let mut tier_t = Translator::new("/w".into(), Some("gpt-fast".into()), None, None);
        tier_t.set_service_tier("priority", &["priority"]).unwrap();
        let mut params = json!({});
        tier_t.choose_for_turns(&mut params);
        assert_eq!(params["serviceTier"], json!("priority"));
        tier_t.mark_service_tier_sent();
        tier_t.set_model_with_tiers(Some("gpt-plain".into()), Some(&[]));
        let mut next = json!({});
        tier_t.choose_for_turns(&mut next);
        assert_eq!(next["serviceTier"], json!("default"));
    }

    #[test]
    fn interrupt_and_modes() {
        let mut t = Translator::new(
            "/w".into(),
            Some("gpt-x".into()),
            Some(PermissionMode::FullAccess),
            None,
        );
        t.thread_id = Some("T".into());
        let out = t.start_turn("go");
        let Out::Send(turn) = &out[1] else { panic!() };
        assert_eq!(turn["params"]["approvalPolicy"], "never");
        assert_eq!(turn["params"]["sandboxPolicy"]["type"], "dangerFullAccess");
        assert_eq!(turn["params"]["model"], "gpt-x");
        // No turn id yet: it goes out with that, and what was written into
        // the turn doesn't.
        assert!(t.interrupt().is_empty());
        t.steer_with("and this", &[]);
        let out = t.on_line(r#"{"method":"turn/started","params":{"turn":{"id":"U"}}}"#);
        assert!(
            matches!(events(&out)[..], [HarnessEvent::Notice { text, .. }] if text == "Not sent: and this")
        );
        let Out::Send(v) = &out[0] else { panic!() };
        assert_eq!(v["method"], "turn/interrupt");
        let out = t.on_line(
            r#"{"method":"turn/completed","params":{"turn":{"id":"U","status":"interrupted"}}}"#,
        );
        assert!(matches!(
            events(&out).last().unwrap(),
            HarnessEvent::TurnCompleted {
                status: TurnStatus::Interrupted,
                ..
            }
        ));
    }

    /// The one card in `out`: its name, title, detail and choices.
    fn card(out: &[Out]) -> (String, String, Value, Vec<DecisionKind>) {
        match out {
            [
                Out::Event(HarnessEvent::RequestOpened {
                    native_id,
                    title,
                    detail,
                    options,
                    ..
                }),
            ] => (
                native_id.clone(),
                title.clone(),
                detail.clone(),
                options.clone(),
            ),
            other => panic!("{other:?}"),
        }
    }

    fn asks(id: u64, method: &str, params: Value) -> String {
        json!({"id": id, "method": method, "params": params}).to_string()
    }

    fn asks_mcp(id: u64, server: &str) -> String {
        asks(
            id,
            "mcpServer/elicitation/request",
            json!({"serverName": server, "mode": "form", "message": "Allow?",
                "_meta": {"codex_approval_kind": "mcp_tool_call", "tool_name": "list_threads",
                          "tool_params": {"limit": 3}}}),
        )
    }

    #[test]
    fn every_step_codex_asks_about_waits_for_the_person() {
        for mode in [
            None,
            Some(PermissionMode::ReadOnly),
            Some(PermissionMode::AskAll),
            Some(PermissionMode::AcceptEdits),
            Some(PermissionMode::Auto),
            Some(PermissionMode::FullAccess),
        ] {
            every_step_waits(mode);
        }
    }

    fn every_step_waits(mode: Option<PermissionMode>) {
        let mut t = Translator::new("/w".into(), None, mode, None);
        for (i, server) in ["agentloft", "github", ""].into_iter().enumerate() {
            let (id, title, detail, _) = card(&t.on_line(&asks_mcp(i as u64, server)));
            assert_eq!(title, format!("MCP: {server} · list_threads"));
            assert_eq!(detail["input"]["limit"], 3);
            let reply = t.respond(&id, DecisionKind::Deny, None);
            let Out::Send(v) = &reply[0] else { panic!() };
            assert_eq!(v["id"], i);
            assert_eq!(v["result"]["action"], "decline");
        }
        for kind in ["commandExecution", "fileChange"] {
            let method = format!("item/{kind}/requestApproval");
            t.on_line(&changes_file("T", "i"));
            let params = json!({"threadId": "T", "itemId": "i", "command": "mcp__agentloft__x"});
            let out = t.on_line(&asks(9, &method, params));
            let reply = t.respond(&card(&out).0, DecisionKind::Deny, None);
            let Out::Send(v) = &reply[0] else { panic!() };
            assert_eq!(v["result"]["decision"], "decline");
        }
        // Once is once, and after a yes for the session the next is asked.
        let (id, ..) = card(&t.on_line(&asks_mcp(10, "agentloft")));
        let reply = t.respond(&id, DecisionKind::AllowOnce, None);
        let Out::Send(v) = &reply[0] else { panic!() };
        assert_eq!(v["result"]["action"], "accept");
        assert!(!v.to_string().contains("persist"), "{v}");
        let (id, ..) = card(&t.on_line(&asks_mcp(11, "agentloft")));
        t.respond(&id, DecisionKind::AllowSession, None);
        card(&t.on_line(&asks_mcp(12, "agentloft")));
        // A form we can't show is never agreed to.
        let form = json!({"serverName": "agentloft", "mode": "form", "message": "Sure?"});
        let out = t.on_line(&asks(13, "mcpServer/elicitation/request", form));
        let [Out::Send(v)] = out.as_slice() else {
            panic!("{out:?}")
        };
        assert_eq!(v["result"]["action"], "decline");
    }

    #[test]
    fn a_card_shows_the_whole_command_and_all_a_yes_allows() {
        let mut t = Translator::new("/w".into(), None, None, None);
        let mut ask = |params: Value| {
            let out = t.on_line(&asks(1, "item/commandExecution/requestApproval", params));
            let (id, title, detail, _) = card(&out);
            t.respond(&id, DecisionKind::Deny, None);
            (title, detail)
        };
        // `commandActions` is the short form, `command` is what runs.
        let (title, detail) = ask(json!({
            "command": "/bin/bash -lc 'cat a.txt | tee b.txt'",
            "commandActions": [{"type": "read", "command": "cat a.txt"}],
            "cwd": "/etc", "additionalPermissions": {"network": {"enabled": true}},
            "networkApprovalContext": {"host": "a.example", "protocol": "https"},
        }));
        assert_eq!(title, "Shell: cat a.txt | tee b.txt");
        assert_eq!(detail["input"]["command"], "cat a.txt | tee b.txt");
        assert_eq!(
            detail["input"]["additionalPermissions"]["network"]["enabled"],
            true
        );
        assert_eq!(detail["input"]["cwd"], "/etc");
        assert_eq!(
            detail["input"]["networkApprovalContext"]["host"],
            "a.example"
        );
        assert!(detail.get("always").is_none());
        // Words typed into a command that runs already.
        let typed = json!({"command": "yes", "cwd": "/w", "kind": "writeStdin"});
        assert_eq!(ask(typed).1["input"]["kind"], "writeStdin");
        let plain = json!({"command": "ls", "cwd": "/w", "kind": "command"});
        let plain = ask(plain).1["input"].take();
        assert_eq!(plain, json!({"command": "ls", "cwd": "/w"}));
        // Only a connection.
        let (title, detail) = ask(json!({"networkApprovalContext": {"host": "a.example"}}));
        assert_eq!(title, "Network: a.example");
        assert!(detail["input"].get("command").is_none());
        // Not one quoted text: shown as it came.
        let raw = "/bin/bash -lc 'a' && b 'c'";
        assert_eq!(ask(json!({"command": raw})).1["input"]["command"], raw);
        let (_, detail) = ask(json!({
            "command": "npm test",
            "proposedExecpolicyAmendment": ["npm", "test"],
            "availableDecisions": ["accept", {"acceptWithExecpolicyAmendment": {}}, "cancel"],
        }));
        assert_eq!(detail["always"], "");
        assert_eq!(detail["covers"], "every command that starts with: npm test");
        // Nothing of it where the yes is for the session.
        let (_, detail) = ask(json!({
            "command": "npm test",
            "proposedExecpolicyAmendment": ["npm", "test"],
            "availableDecisions": ["accept", "acceptForSession", "cancel"],
        }));
        assert!(detail.get("covers").is_none() && detail.get("always").is_none());
        t.on_line(&changes_file("T", "i"));
        let out = t.on_line(&asks(
            2,
            "item/fileChange/requestApproval",
            json!({"threadId": "T", "itemId": "i", "grantRoot": "/etc"}),
        ));
        assert_eq!(card(&out).2["input"]["grantRoot"], "/etc");
    }

    #[test]
    fn a_file_change_is_asked_about_with_its_files_and_the_change() {
        let mut t = Translator::new("/w".into(), None, None, None);
        let item = |method: &str, changes: Value| {
            json!({"method": method, "params": {"threadId": "T", "turnId": "U",
                "item": {"type": "fileChange", "id": "i", "status": "inProgress",
                         "changes": changes}}})
            .to_string()
        };
        let change = |path: &str, kind: Value| json!({"path": path, "kind": kind, "diff": "+x\n"});
        let one = change("/w/a.rs", json!({"type": "add"}));
        let two = change("/w/b.rs", json!({"type": "update", "move_path": "/etc/c"}));
        let ask = |t: &mut Translator, id| {
            let params = json!({"threadId": "T", "itemId": "i"});
            let (name, title, detail, _) =
                card(&t.on_line(&asks(id, "item/fileChange/requestApproval", params)));
            t.respond(&name, DecisionKind::Deny, None);
            (title, detail)
        };
        t.on_line(&item("item/started", json!([one, two])));
        let (title, detail) = ask(&mut t, 1);
        assert_eq!(title, "Edit: /w/a.rs +2 more");
        assert_eq!(
            detail["input"]["files"],
            json!(["/w/a.rs", "/w/b.rs", "/etc/c"])
        );
        assert_eq!(detail["input"]["removes"], json!(["/w/b.rs"]));
        assert_eq!(
            detail["diff"],
            "add /w/a.rs\n+x\nupdate /w/b.rs → /etc/c\n+x"
        );
        t.on_line(&item("item/started", json!([one])));
        let input = ask(&mut t, 2).1["input"].take();
        assert_eq!(input, json!({ "file_path": "/w/a.rs" }));
        // However it is said that a file is gone from its place.
        for kind in [
            json!({"type": "update", "movePath": "/etc/c"}),
            json!({"type": "delete"}),
            json!("delete"),
        ] {
            t.on_line(&item("item/started", json!([change("/w/b.rs", kind)])));
            let input = ask(&mut t, 2).1["input"].take();
            assert_eq!(input["removes"], json!(["/w/b.rs"]), "{input}");
        }
        let unnamed = json!({"kind": {"type": "update"}, "diff": "x"});
        t.on_line(&item("item/started", json!([one, unnamed])));
        assert!(!ask(&mut t, 2).1["input"]["removes"].is_null());
        // Done: nothing of it stays.
        t.on_line(&item("item/completed", json!([one])));
        assert!(t.changes.is_empty());
        let long = json!({"path": "a", "kind": {"type": "add"}, "diff": "é".repeat(20_000)});
        assert!(
            changes_text(&[long])
                .text
                .ends_with("\n… (7 more characters)")
        );
    }

    fn changes_file(thread: &str, id: &str) -> String {
        json!({"method": "item/started", "params": {"threadId": thread, "turnId": "U",
            "item": {"type": "fileChange", "id": id, "status": "inProgress",
                     "changes": [{"path": "/w/a", "kind": {"type": "add"}, "diff": "x"}]}}})
        .to_string()
    }

    #[test]
    fn a_request_that_says_nothing_is_refused() {
        let mut t = Translator::new("/w".into(), None, None, None);
        t.thread_id = Some("T".into());
        let shell = "item/commandExecution/requestApproval";
        let file = "item/fileChange/requestApproval";
        let mcp = json!({"mode": "form", "_meta": {"codex_approval_kind": "mcp_tool_call"}});
        for (method, params) in [
            (file, json!({"threadId": "T", "itemId": "new"})),
            (shell, json!({"itemId": "i", "command": " "})),
            (
                shell,
                json!({"itemId": "i", "additionalPermissions": {"network": null}}),
            ),
            ("mcpServer/elicitation/request", mcp),
        ] {
            let out = t.on_line(&asks(1, method, params));
            let [Out::Send(v), Out::Event(HarnessEvent::Notice { .. })] = out.as_slice() else {
                panic!("{out:?}")
            };
            let said = [&v["result"]["decision"], &v["result"]["action"]];
            assert!(said.iter().any(|said| **said == "decline"), "{v}");
        }
        let more = json!({"itemId": "i", "additionalPermissions": {"network": true}});
        assert_eq!(
            card(&t.on_line(&asks(2, shell, more))).1,
            "More permissions"
        );
        // A subagent's change is still known when the main turn ends, until
        // its own does.
        t.on_line(&changes_file("sub", "i"));
        let ended = |thread: &str| {
            json!({"method": "turn/completed", "params": {"threadId": thread,
                "turn": {"id": "U", "status": "completed"}}})
            .to_string()
        };
        t.on_line(&ended("T"));
        let of_sub = json!({"threadId": "sub", "itemId": "i"});
        let (_, title, ..) = card(&t.on_line(&asks(3, file, of_sub)));
        assert_eq!(title, "Edit: /w/a");
        t.on_line(&ended("sub"));
        assert!(t.changes.is_empty());
    }

    #[test]
    fn whatever_ends_a_turn_answers_who_still_waits() {
        type End = fn(&mut Translator) -> Vec<Out>;
        let ends: [End; 3] = [
            |t| t.say("Nothing to do".into()),
            |t| {
                let id = t.request(Pending::TurnStart, "turn/start", json!({}))["id"].clone();
                t.on_line(&json!({"id": id, "error": {"message": "no"}}).to_string())
            },
            |t| t.on_line(r#"{"method":"turn/completed","params":{"turn":{"status":"failed"}}}"#),
        ];
        for end in ends {
            let mut t = Translator::new("/w".into(), None, None, None);
            let (name, ..) = card(&t.on_line(&asks_mcp(6, "e")));
            let out = end(&mut t);
            let [
                Out::Send(v),
                Out::Event(HarnessEvent::RequestResolved { native_id }),
                rest @ ..,
            ] = out.as_slice()
            else {
                panic!("{out:?}")
            };
            assert_eq!(
                (&v["id"], &v["result"]["action"]),
                (&json!(6), &json!("decline"))
            );
            assert_eq!(*native_id, name);
            let ended = |o: &Out| matches!(o, Out::Event(HarnessEvent::TurnCompleted { .. }));
            assert!(rest.iter().any(ended), "{rest:?}");
        }
    }

    #[test]
    fn an_answer_reaches_only_the_request_it_was_given_to() {
        let mut t = Translator::new("/w".into(), None, None, None);
        let (first, ..) = card(&t.on_line(&asks_mcp(4, "a")));
        t.respond(&first, DecisionKind::Deny, None);
        let (second, ..) = card(&t.on_line(&asks_mcp(4, "b")));
        assert!(t.respond(&first, DecisionKind::AllowOnce, None).is_empty());
        // Two open ones with the same id: neither goes ahead.
        let out = t.on_line(&asks_mcp(4, "c"));
        let [
            Out::Send(refused),
            Out::Event(HarnessEvent::RequestResolved { native_id }),
        ] = out.as_slice()
        else {
            panic!("{out:?}")
        };
        assert!(refused.get("result").is_none() && refused["error"].is_object());
        assert_eq!(*native_id, second);
        assert!(t.respond(&second, DecisionKind::AllowOnce, None).is_empty());
        // One that Codex took back.
        let (third, ..) = card(&t.on_line(&asks_mcp(5, "d")));
        t.thread_id = Some("T".into());
        let out = t.on_line(
            r#"{"method":"serverRequest/resolved","params":{"threadId":"sub","requestId":5}}"#,
        );
        assert!(
            matches!(out.as_slice(), [Out::Event(HarnessEvent::RequestResolved { native_id })] if *native_id == third)
        );
        assert!(t.respond(&third, DecisionKind::AllowOnce, None).is_empty());
        // The turn ends: who still waits hears no.
        let (fourth, ..) = card(&t.on_line(&asks_mcp(6, "e")));
        let out = t.on_line(
            r#"{"method":"turn/completed","params":{"threadId":"T","turn":{"id":"U","status":"completed"}}}"#,
        );
        assert!(
            matches!(&out[0], Out::Send(v) if v["id"] == 6 && v["result"]["action"] == "decline")
        );
        assert!(
            matches!(&out[1], Out::Event(HarnessEvent::RequestResolved { native_id }) if *native_id == fourth)
        );
        assert!(t.respond(&fourth, DecisionKind::AllowOnce, None).is_empty());
    }

    /// As Codex 0.180.0 wrote them.
    #[test]
    fn a_command_comes_whole_out_of_its_shell() {
        for (raw, command) in [
            (
                r###"/bin/bash -lc "rg -n 'Paper, |Ink' docs""###,
                r###"rg -n 'Paper, |Ink' docs"###,
            ),
            (
                r###"/bin/bash -lc "echo \"it's\" # note""###,
                r###"echo "it's" # note"###,
            ),
            (
                r###"/bin/bash -lc "echo a && cat 'b c.txt' | head -3""###,
                r###"echo a && cat 'b c.txt' | head -3"###,
            ),
            (
                r###"/bin/bash -lc 'echo $HOME `date` "x'"\\ny\"
echo two""###,
                r###"echo $HOME `date` "x\ny"
echo two"###,
            ),
            (
                r###"/bin/bash -lc "echo '"'!x'"' \"a'b\\\"c\"""###,
                r###"echo '!x' "a'b\"c""###,
            ),
        ] {
            assert_eq!(whole_command(&json!({ "command": raw })), command);
        }
        for raw in [
            "bash -lc 'a' # b",
            "bash -lc a b",
            "/tmp/bash -lc 'a b'",
            "/usrbash -lc 'a b'",
            "bash -c 'a'",
            "python -lc 'a b'",
            "bash -lc 'a",
            "npm  test",
        ] {
            assert_eq!(whole_command(&json!({ "command": raw })), raw);
        }
        // A step is called by its short form, and has all of it.
        let step = json!({"type": "commandExecution", "id": "i",
            "command": "/bin/bash -lc 'cd docs && cat a.txt'",
            "commandActions": [{"type": "read", "command": "cat a.txt"}]});
        let Some(HarnessEvent::ItemStarted {
            body: ItemBody::ToolCall { title, input, .. },
            ..
        }) = item_started(&step, "/w")
        else {
            panic!()
        };
        assert_eq!(title, "cat a.txt");
        assert_eq!(input["command"], "cd docs && cat a.txt");
    }

    /// What an end that never came leaves open is looked for, and ended once
    /// it is missing twice in a row.
    #[test]
    fn a_command_whose_end_never_comes_is_looked_for() {
        let mut t = Translator::new("/w".into(), None, None, None);
        t.thread_id = Some("T".into());
        let item = |method: &str, kind: &str, id: &str, process: Value| {
            json!({"method": method, "params": {"threadId": "T", "item": {
                "type": kind, "id": id, "command": "x", "processId": process}}})
        };
        let started = |id: &str, process| item("item/started", "commandExecution", id, process);
        // Whom a look ends, with `data` for an answer.
        let look = |t: &mut Translator, rest: Value| -> Vec<String> {
            let asked = t.look();
            let [Out::Send(ask)] = asked.as_slice() else {
                panic!("{asked:?}")
            };
            assert_eq!(ask["method"], "thread/backgroundTerminals/list");
            let mut answer = json!({"id": ask["id"]});
            answer
                .as_object_mut()
                .unwrap()
                .extend(rest.as_object().unwrap().clone());
            let out = t.on_value(&answer);
            let ended = |e: &HarnessEvent| match e {
                HarnessEvent::ItemCompleted { native_id, .. } => Some(native_id.clone()),
                _ => None,
            };
            events(&out).into_iter().filter_map(ended).collect()
        };
        let lists = |ids: &[&str]| {
            let data: Vec<_> = ids.iter().map(|id| json!({"itemId": id})).collect();
            json!({"result": {"data": data, "nextCursor": null}})
        };
        assert_eq!(t.next_look(), None);
        t.on_value(&started("a", json!("1")));
        assert_eq!(t.next_look(), None, "it is what Codex is at");
        // This one waits for the person.
        t.on_value(&started("b", Value::Null));
        assert_eq!(t.next_look(), Some(FIRST_LOOK));
        assert!(look(&mut t, lists(&["a"])).is_empty());
        assert_eq!(t.next_look(), Some(FIRST_LOOK * 2), "less and less often");
        for _ in 0..12 {
            assert!(look(&mut t, lists(&["a"])).is_empty());
        }
        assert_eq!(t.next_look(), Some(LAST_LOOK));

        assert!(look(&mut t, lists(&[])).is_empty());
        assert_eq!(t.next_look(), Some(FIRST_LOOK));
        // No answer is none.
        for nothing in [
            json!({"error": {"code": -32600, "message": "unknown"}}),
            json!({"result": {}}),
            json!({"result": {"data": [], "nextCursor": "more"}}),
        ] {
            assert!(look(&mut t, nothing).is_empty());
        }
        assert!(look(&mut t, lists(&["a"])).is_empty());
        assert!(look(&mut t, lists(&[])).is_empty(), "not twice in a row");
        assert_eq!(look(&mut t, lists(&[])), ["a"]);
        assert!(look(&mut t, lists(&[])).is_empty(), "b never ran");
        // Once it has, it is as good as any.
        assert!(look(&mut t, lists(&["b"])).is_empty());
        assert!(look(&mut t, lists(&[])).is_empty());
        t.on_value(&item("item/completed", "commandExecution", "b", json!("2")));
        assert!(look(&mut t, lists(&[])).is_empty(), "its end came");

        // Nothing of a turn that is over is looked for, but what still runs
        // is, seldom: the agent doesn't rest as long.
        t.on_value(&started("c", json!("3")));
        t.on_value(&item("item/started", "agentMessage", "m", Value::Null));
        assert!(t.next_look().is_some());
        let over = json!({"method": "turn/completed",
            "params": {"threadId": "T", "turn": {"id": "U", "status": "completed"}}});
        let out = t.on_value(&over);
        let Some(Out::Send(ask)) = out.last() else {
            panic!("{out:?}")
        };
        assert_eq!(t.next_look(), None);
        t.on_value(&json!({"id": ask["id"], "result": {"data": [{"itemId": "c"}]}}));
        assert_eq!(t.next_look(), Some(LEFT_RUNNING_LOOK));
        assert!(look(&mut t, lists(&[])).is_empty());
        assert_eq!(t.next_look(), None);
        // An end that comes now still counts.
        let end = item("item/completed", "commandExecution", "c", json!("3"));
        let out = t.on_value(&end);
        assert!(matches!(
            events(&out)[..],
            [HarnessEvent::ItemCompleted { .. }]
        ));

        // One the person is asked about can wait as long as they like. Once
        // they have answered, it ran, whatever its process.
        t.on_value(&started("d", Value::Null));
        let question = json!({"id": 90, "method": "item/commandExecution/requestApproval",
            "params": {"threadId": "T", "itemId": "d", "command": "x"}});
        let out = t.on_value(&question);
        let [HarnessEvent::RequestOpened { native_id, .. }] = events(&out)[..] else {
            panic!("{out:?}")
        };
        t.on_value(&item("item/started", "agentMessage", "n", Value::Null));
        assert_eq!(t.next_look(), None);
        t.respond(native_id, DecisionKind::AllowOnce, None);
        assert_eq!(t.next_look(), Some(FIRST_LOOK));
        assert!(look(&mut t, lists(&[])).is_empty());
        assert_eq!(look(&mut t, lists(&[])), ["d"]);
        // So has one that wrote something.
        t.on_value(&started("e", Value::Null));
        t.on_value(&json!({"method": "item/commandExecution/outputDelta",
            "params": {"threadId": "T", "itemId": "e", "delta": "x"}}));
        for _ in 0..3 {
            assert!(look(&mut t, lists(&[])).is_empty(), "Codex is still at it");
        }
        t.on_value(&item("item/started", "agentMessage", "o", Value::Null));
        assert!(look(&mut t, lists(&[])).is_empty());
        assert_eq!(look(&mut t, lists(&[])), ["e"]);
        // Asked about once more, after it ran.
        t.on_value(&started("f", json!("6")));
        t.on_value(&item("item/started", "agentMessage", "p", Value::Null));
        let question = json!({"id": 91, "method": "item/commandExecution/requestApproval",
            "params": {"threadId": "T", "itemId": "f", "command": "x"}});
        t.on_value(&question);
        for _ in 0..3 {
            assert!(look(&mut t, lists(&[])).is_empty(), "it waits for a yes");
        }
    }

    #[test]
    fn request_user_input_is_a_question() {
        let mut t = Translator::new("/w".into(), None, None, None);
        let out = t.on_line(
            r#"{"id":7,"method":"item/tool/requestUserInput","params":{"threadId":"t","turnId":"u","itemId":"i1","isBlocking":true,"questions":[{"id":"db","header":"Database","question":"Which DB?","isOther":true,"options":[{"label":"SQLite","description":"a file"}]},{"id":"key","header":"Key","question":"API key?","isSecret":true,"options":null}]}}"#,
        );
        let Out::Event(HarnessEvent::RequestOpened {
            native_id,
            kind,
            detail,
            ..
        }) = &out[0]
        else {
            panic!("{out:?}")
        };
        assert_eq!(*kind, RequestKind::Question);
        let qs: Vec<Question> = serde_json::from_value(detail["questions"].clone()).unwrap();
        assert_eq!((qs[0].id.as_str(), qs[0].allow_other), ("db", true));
        assert!(qs[1].secret && qs[1].allow_other && qs[1].options.is_empty());
        let reply = RequestReply {
            answers: vec![loft_protocol::QuestionAnswer {
                id: "db".into(),
                answers: vec!["SQLite".into()],
            }],
            message: None,
        };
        let out = t.respond(native_id, DecisionKind::AllowOnce, Some(reply));
        let Out::Send(v) = &out[0] else { panic!() };
        assert_eq!(v["id"], 7);
        assert_eq!(v["result"]["answers"]["db"]["answers"][0], "SQLite");
    }

    #[test]
    fn the_limits_alone_are_one_question() {
        let mut t = Translator::new("/w".into(), None, None, None);
        let init = t.initialize();
        t.on_line(&json!({"id": init["id"], "result": {}}).to_string());
        let (q, outs) = t.limits();
        let [Out::Send(asked)] = outs.as_slice() else {
            panic!("{outs:?}")
        };
        assert_eq!(asked["method"], "account/rateLimits/read");
        let limits = json!({"rateLimits": {"primary": {"usedPercent": 96}}});
        let out = t.on_line(&json!({"id": asked["id"], "result": limits}).to_string());
        let [
            Out::Reply {
                query,
                result: Ok(v),
            },
        ] = out.as_slice()
        else {
            panic!("{out:?}")
        };
        assert_eq!(*query, q);
        assert_eq!(v["rateLimits"], limits);
    }

    #[test]
    fn status_query_collects_its_parts() {
        let mut t = Translator::new("/w".into(), None, None, None);
        // Before `initialize` answers, the query waits.
        let (q, outs) = t.query();
        assert!(outs.is_empty());
        let init = t.initialize();
        let init_id = init["id"].as_u64().unwrap();
        let outs = t.on_line(&format!(r#"{{"id":{init_id},"result":{{}}}}"#));
        let ids: Vec<u64> = outs
            .iter()
            .filter_map(|o| match o {
                Out::Send(v)
                    if v.get("method")
                        .and_then(Value::as_str)
                        .is_some_and(|m| m.starts_with("account/")) =>
                {
                    v["id"].as_u64()
                }
                _ => None,
            })
            .collect();
        assert_eq!(ids.len(), 3);
        assert!(
            t.on_line(&format!(
                r#"{{"id":{},"result":{{"account":{{"email":"a@b"}}}}}}"#,
                ids[0]
            ))
            .is_empty()
        );
        assert!(
            t.on_line(&format!(
                r#"{{"id":{},"error":{{"message":"no"}}}}"#,
                ids[1]
            ))
            .is_empty()
        );
        let out = t.on_line(&format!(
            r#"{{"id":{},"result":{{"summary":{{}}}}}}"#,
            ids[2]
        ));
        let [
            Out::Reply {
                query,
                result: Ok(v),
            },
        ] = out.as_slice()
        else {
            panic!("expected the reply");
        };
        assert_eq!(*query, q);
        assert_eq!(v["account"]["account"]["email"], "a@b");
        assert!(v["rateLimits"].is_null());
        assert_eq!(v["session"]["cwd"], "/w");
    }

    fn sent<'a>(out: &'a [Out], method: &str) -> Option<&'a Value> {
        out.iter().find_map(|o| match o {
            Out::Send(v) if v["method"] == method => Some(v),
            _ => None,
        })
    }

    #[test]
    fn codex_says_which_message_it_read() {
        let mut t = Translator::new("/w".into(), None, None, None);
        t.thread_id = Some("T".into());
        t.turn_id = Some("U".into());
        let read = json!({"method": "item/started", "params": {"threadId": "T", "turnId": "U", "item":
            {"type": "userMessage", "id": "m", "content": [{"type": "text", "text": "and this"}]}}});
        let out = t.on_value(&read);
        assert!(
            matches!(&out[..], [Out::Event(HarnessEvent::Read(text))] if text == "and this"),
            "{out:?}"
        );
        // One with only a picture has no words to go by.
        let picture = json!({"method": "item/started", "params": {"threadId": "T", "turnId": "U", "item":
            {"type": "userMessage", "id": "n", "content": [{"type": "localImage", "path": "/a.png"}]}}});
        assert!(t.on_value(&picture).is_empty());
    }

    #[test]
    fn steering_waits_for_the_turn_id_then_goes_in() {
        let mut t = Translator::new("/w".into(), None, None, None);
        t.thread_id = Some("T1".into());
        let out = t.start_turn_with("first", &[]);
        let start = sent(&out, "turn/start").expect("turn/start")["id"]
            .as_u64()
            .unwrap();
        // Codex hasn't said which turn yet: the message waits.
        assert!(t.steer_with("second", &[]).is_empty());
        let out = t.on_line(&format!(
            r#"{{"id":{start},"result":{{"turn":{{"id":"U1"}}}}}}"#
        ));
        let steer = sent(&out, "turn/steer").expect("turn/steer");
        assert_eq!(steer["params"]["expectedTurnId"], "U1");
        assert_eq!(steer["params"]["input"][0]["text"], "second");
        // No new turn for it.
        assert!(
            !out.iter()
                .any(|o| matches!(o, Out::Event(HarnessEvent::TurnStarted)))
        );
        // With the id known, it goes straight in.
        let out = t.steer_with("third", &[]);
        assert!(sent(&out, "turn/steer").is_some());
    }

    #[test]
    fn a_steer_that_misses_the_turn_starts_the_next() {
        let mut t = Translator::new("/w".into(), None, None, None);
        t.thread_id = Some("T1".into());
        t.turn_id = Some("U1".into());
        let out = t.steer_with("late", &[]);
        let id = sent(&out, "turn/steer").unwrap()["id"].as_u64().unwrap();
        t.turn_id = None; // the turn ended meanwhile
        let out = t.on_line(&format!(
            r#"{{"id":{id},"error":{{"message":"no active turn"}}}}"#
        ));
        assert!(matches!(out[0], Out::Event(HarnessEvent::TurnStarted)));
        let start = sent(&out, "turn/start").expect("a new turn");
        assert_eq!(start["params"]["input"][0]["text"], "late");
    }

    #[test]
    fn commands_and_skills() {
        let mut t = Translator::new("/w".into(), None, None, None);
        let only = |out: Vec<Out>| match <[Out; 1]>::try_from(out) {
            Ok([Out::Send(v)]) => v,
            other => panic!("{other:?}"),
        };
        let review = only(t.turn_start("/review", &[], "T1"));
        assert_eq!(review["method"], "review/start");
        assert_eq!(review["params"]["target"]["type"], "uncommittedChanges");
        let custom = only(t.turn_start("/review look at auth", &[], "T1"));
        assert_eq!(custom["params"]["target"]["instructions"], "look at auth");
        assert_eq!(
            only(t.turn_start("/compact", &[], "T1"))["method"],
            "thread/compact/start"
        );
        // One Codex doesn't offer here is a message like any other.
        let init = only(t.turn_start("/init", &[], "T1"));
        assert_eq!(init["method"], "turn/start");
        assert_eq!(init["params"]["input"][0]["text"], "/init");
        // Skills arrive as commands that insert `$name`, and a mention sends the skill.
        let id = t.request(Pending::Skills, "skills/list", json!({}))["id"]
            .as_u64()
            .unwrap();
        let out = t.on_line(&format!(
            r#"{{"id":{id},"result":{{"data":[{{"cwd":"/w","errors":[],"skills":[{{"name":"pdf","path":"/s/pdf/SKILL.md","description":"PDFs","enabled":true,"scope":"user"}}]}}]}}}}"#
        ));
        let [Out::Event(HarnessEvent::CommandsAvailable(cmds))] = out.as_slice() else {
            panic!("expected the commands");
        };
        let pdf = cmds.iter().find(|c| c.name == "pdf").unwrap();
        assert_eq!(pdf.insert, "$pdf");
        assert!(cmds.iter().any(|c| c.name == "review" && c.builtin));
        let turn = only(t.turn_start("use $pdf on this", &[], "T1"));
        assert_eq!(turn["params"]["input"][1]["type"], "skill");
        assert_eq!(turn["params"]["input"][1]["path"], "/s/pdf/SKILL.md");
    }

    #[test]
    fn goals_and_codex_started_turns() {
        let mut t = Translator::new("/w".into(), None, None, None);
        t.thread_id = Some("T1".into());
        let sent = |out: &[Out]| -> Vec<(String, Value)> {
            out.iter()
                .filter_map(|o| match o {
                    Out::Send(v) => {
                        Some((v["method"].as_str().unwrap_or("").to_owned(), v.clone()))
                    }
                    _ => None,
                })
                .collect()
        };
        // A new goal is all Codex is given: it starts the turn by itself.
        let out = t.start_turn_with("/goal make the tests pass", &[]);
        let s = sent(&out);
        let methods: Vec<&str> = s.iter().map(|(m, _)| m.as_str()).collect();
        assert_eq!(methods, ["thread/goal/set"]);
        assert_eq!(s[0].1["params"]["objective"], "make the tests pass");
        assert_eq!(s[0].1["params"]["status"], "active");
        // The answer comes first: said, and Codex's turn is one of its own.
        let id = s[0].1["id"].as_u64().unwrap();
        let answer = format!(r#"{{"id":{id},"result":{{"goal":{{"status":"active"}}}}}}"#);
        let begun = r#"{"method":"turn/started","params":{"turn":{"id":"U1"}}}"#;
        let ended =
            r#"{"method":"turn/completed","params":{"turn":{"id":"U1","status":"completed"}}}"#;
        assert!(matches!(
            events(&t.on_line(&answer)).last(),
            Some(HarnessEvent::TurnCompleted { .. })
        ));
        assert!(matches!(
            events(&t.on_line(begun))[..],
            [HarnessEvent::TurnStarted]
        ));
        t.on_line(ended);
        // The turn begins first: it is the one the user started.
        let out = t.start_turn_with("/goal make the tests pass", &[]);
        let id = sent(&out)[0].1["id"].as_u64().unwrap();
        assert!(events(&t.on_line(begun)).is_empty());
        let answer = format!(r#"{{"id":{id},"result":{{"goal":{{"status":"active"}}}}}}"#);
        assert!(t.on_line(&answer).is_empty());
        t.on_line(ended);
        // A goal Codex refuses ends the turn, with its reason.
        let out = t.start_turn_with("/goal make the tests pass", &[]);
        let id = sent(&out)[0].1["id"].as_u64().unwrap();
        let out = t.on_line(&format!(
            r#"{{"id":{id},"error":{{"message":"no goals"}}}}"#
        ));
        assert!(events(&out).iter().any(|e| matches!(e, HarnessEvent::ItemCompleted { body: Some(ItemBody::AssistantMessage { text }), .. } if text == "Codex: no goals")));
        assert!(matches!(
            events(&out).last(),
            Some(HarnessEvent::TurnCompleted { .. })
        ));
        // `/goal pause` answers itself and ends the turn.
        let out = t.start_turn_with("/goal pause", &[]);
        let id = sent(&out)[0].1["id"].as_u64().unwrap();
        let out = t.on_line(&format!(r#"{{"id":{id},"result":{{"goal":null}}}}"#));
        let ev = events(&out);
        assert!(matches!(
            ev.last(),
            Some(HarnessEvent::TurnCompleted { .. })
        ));
        assert!(ev.iter().any(|e| matches!(e, HarnessEvent::ItemCompleted { body: Some(ItemBody::AssistantMessage { text }), .. } if text == "Goal paused.")));
    }

    #[test]
    fn a_thread_opens_with_the_picked_model_and_mode() {
        for (resume, fork) in [(None, None), (Some("T"), None), (None, Some("T"))] {
            let mode = Some(PermissionMode::ReadOnly);
            let mut t = Translator::new(
                "/w".into(),
                Some("m".into()),
                mode,
                resume.map(str::to_owned),
            );
            t.own = Some(OwnConfig::default());
            t.fork_from = fork.map(str::to_owned);
            t.initialize();
            let out = t.on_line(r#"{"id":1,"result":{}}"#);
            let Out::Send(open) = &out[1] else { panic!() };
            let params = &open["params"];
            assert_eq!(params["model"], "m");
            assert_eq!(params["approvalPolicy"], "untrusted");
            assert_eq!(params["sandbox"], "read-only");
        }
    }

    fn review(thread: &str, item: &str, status: &str, action: Value) -> Value {
        json!({ "method": "item/autoApprovalReview/completed", "params": {
            "threadId": thread, "turnId": "U1", "reviewId": "R1", "targetItemId": item,
            "review": { "status": status, "rationale": "Too risky." }, "action": action,
        }})
    }

    fn push() -> Value {
        json!({ "type": "command", "command": "/bin/bash -lc 'git push'", "cwd": "/w" })
    }

    /// The person may allow it, whoever of Codex's agents tried it, and the
    /// conversation is told ahead of their message.
    #[test]
    fn what_the_reviewer_refused_is_allowed_with_the_next_message() {
        let mut t = Translator::new("/w".into(), None, None, None);
        t.thread_id = Some("T1".into());
        let mut yes = Vec::new();
        for thread in ["T1", "helper"] {
            let out = t.on_line(&review(thread, "I1", "denied", push()).to_string());
            let [
                Out::Event(HarnessEvent::HeldBack {
                    title, approval, ..
                }),
            ] = &out[..]
            else {
                panic!("{out:?}")
            };
            assert_eq!(title, "Shell: git push");
            assert_eq!(approval["threadId"], "T1");
            yes.push(approval.clone());
        }
        yes.push(json!({ "threadId": "another", "event": {} }));
        let first = all_sent(t.start_turn_with_handoff(go_ahead(yes), None));
        assert_eq!(methods(&first), [ALLOW, ALLOW, "turn/start"]);
        assert_eq!(first[0]["params"]["event"]["turn_id"], "U1");
        // Once is once.
        let next = all_sent(t.start_turn("and now?"));
        assert!(!methods(&next).contains(&ALLOW));
        // Into the running turn, too.
        t.turn_id = Some("U2".into());
        let into = all_sent(t.steer(go_ahead(vec![yes_in("T1")])));
        assert_eq!(methods(&into), [ALLOW, "turn/steer"]);

        let refused = json!({ "id": first[0]["id"], "error": { "message": "no" } });
        let out = t.on_line(&refused.to_string());
        assert!(
            matches!(&out[..], [Out::Event(HarnessEvent::Notice { .. })]),
            "{out:?}"
        );
        let taken = json!({ "id": first[1]["id"], "result": {} });
        assert!(t.on_line(&taken.to_string()).is_empty());
    }

    const ALLOW: &str = "thread/approveGuardianDeniedAction";

    fn yes_in(thread: &str) -> Value {
        json!({ "threadId": thread, "event": { "id": "R1" } })
    }

    fn go_ahead(allowed: Vec<Value>) -> Message {
        let message = Message::of("go ahead", &[]);
        Message { allowed, ..message }
    }

    fn all_sent(out: Vec<Out>) -> Vec<Value> {
        let sent = |o| match o {
            Out::Send(v) => Some(v),
            _ => None,
        };
        out.into_iter().filter_map(sent).collect()
    }

    fn methods(sent: &[Value]) -> Vec<&str> {
        sent.iter().filter_map(|v| v["method"].as_str()).collect()
    }

    fn opened(t: &mut Translator) -> Vec<Value> {
        let open = all_sent(t.open_thread());
        let opened = json!({ "id": open[0]["id"], "result": { "thread": { "id": "T1" } } });
        all_sent(t.on_line(&opened.to_string()))
    }

    #[test]
    fn a_conversation_opened_again_hears_what_was_allowed_first() {
        let mut t = Translator::new("/w".into(), None, None, Some("T1".into()));
        t.own = Some(OwnConfig::default());
        let _ = t.start_turn_with_handoff(go_ahead(vec![yes_in("T1")]), None);
        let out = opened(&mut t);
        let asked = ["skills/list", "account/read", ALLOW, "turn/start"];
        assert_eq!(methods(&out), asked);
    }

    /// Aere's own words go just ahead of the person's message, never with a command, and count once Codex has them.
    #[test]
    fn it_is_told_something_beside_a_message() {
        let beside = |text| Message {
            beside: Some("There is a Mac mini.".into()),
            ..Message::of(text, &[])
        };
        let mut t = Translator::new("/w".into(), None, None, None);
        t.own = Some(OwnConfig::default());
        t.thread_id = Some("T1".into());
        let out = all_sent(t.start_turn_with_handoff(beside("/compact"), None));
        assert!(!methods(&out).contains(&"thread/inject_items"), "{out:?}");
        let mut t = Translator::new("/w".into(), None, None, None);
        t.own = Some(OwnConfig::default());
        t.thread_id = Some("T1".into());
        let out = all_sent(t.start_turn_with_handoff(beside("hello"), None));
        assert_eq!(methods(&out), ["thread/inject_items", "turn/start"]);
        let says = &out[0]["params"]["items"][0];
        assert_eq!(says["role"], "developer");
        assert_eq!(says["content"][0]["text"], "There is a Mac mini.");
        assert_eq!(out[1]["params"]["input"][0]["text"], "hello");
        let answer = |body: Value| {
            let mut answer = json!({ "id": out[0]["id"] });
            answer
                .as_object_mut()
                .unwrap()
                .extend(body.as_object().unwrap().clone());
            answer.to_string()
        };
        let heard = t.on_line(&answer(json!({ "result": {} })));
        assert!(matches!(heard[..], [Out::Event(HarnessEvent::Told)]));
        // An older Codex, which doesn't know that.
        let out = all_sent(t.start_turn_with_handoff(beside("again"), None));
        let no = json!({ "id": out[0]["id"], "error": { "code": -32601, "message": "no" } });
        assert!(t.on_line(&no.to_string()).is_empty());
    }

    fn allowed_events(out: &[Out]) -> Vec<&HarnessEvent> {
        let events = out.iter().filter_map(|o| match o {
            Out::Event(
                event @ (HarnessEvent::ToldAllowed(_) | HarnessEvent::NotToldAllowed(_)),
            ) => Some(event),
            _ => None,
        });
        events.collect()
    }

    /// The person's yes counts as told when it goes out, and as not told
    /// when Codex refuses to open the conversation. Until then nothing says
    /// either.
    #[test]
    fn it_is_said_whether_codex_was_told_what_is_allowed() {
        let yes = || vec![yes_in("T1")];
        let mut t = Translator::new("/w".into(), None, None, None);
        t.own = Some(OwnConfig::default());
        let out = t.start_turn_with_handoff(go_ahead(yes()), None);
        assert!(allowed_events(&out).is_empty());
        // Another one, written into the turn that hasn't begun.
        assert!(allowed_events(&t.steer(go_ahead(yes()))).is_empty());
        let open = all_sent(t.open_thread());
        let refused = json!({ "id": open[0]["id"], "error": { "code": 1, "message": "no" } });
        let out = t.on_line(&refused.to_string());
        let said = allowed_events(&out);
        let [HarnessEvent::NotToldAllowed(both)] = &said[..] else {
            panic!("{said:?}")
        };
        assert_eq!(both.len(), 2);

        // Codex has it, and refuses the turn itself.
        let mut t = Translator::new("/w".into(), None, None, None);
        t.own = Some(OwnConfig::default());
        t.thread_id = Some("T1".into());
        let out = t.start_turn_with_handoff(go_ahead(yes()), None);
        assert!(
            matches!(&allowed_events(&out)[..], [HarnessEvent::ToldAllowed(one)] if *one == yes())
        );
        let start = all_sent(out).pop().unwrap();
        let refused = json!({ "id": start["id"], "error": { "code": 1, "message": "no" } });
        assert!(allowed_events(&t.on_line(&refused.to_string())).is_empty());

        // After a stop there is nothing to say.
        let mut t = Translator::new("/w".into(), None, None, Some("T1".into()));
        t.own = Some(OwnConfig::default());
        let _ = t.start_turn_with_handoff(go_ahead(yes()), None);
        assert!(allowed_events(&t.interrupt()).is_empty());
    }

    /// Wherever the message still was when the person stopped, what they
    /// allowed is gone with it.
    #[test]
    fn stopped_before_its_message_goes_out_nothing_is_allowed() {
        // The conversation wasn't open yet.
        let mut t = Translator::new("/w".into(), None, None, Some("T1".into()));
        let _ = t.start_turn_with_handoff(go_ahead(vec![yes_in("T1")]), None);
        let _ = t.interrupt();
        let _ = t.start_turn("another");
        assert!(!methods(&opened(&mut t)).contains(&ALLOW));

        // It waited for a turn that has no id yet, or for one in a mode
        // that may do more.
        for (turn, mode) in [(None, None), (Some("U1"), Some(PermissionMode::ReadOnly))] {
            let mut t = Translator::new("/w".into(), None, None, None);
            t.thread_id = Some("T1".into());
            let started = all_sent(t.start_turn("first"));
            let taken = json!({ "id": started[0]["id"], "result": { "turn": { "id": "U1" } } });
            if turn.is_some() {
                let _ = t.on_line(&taken.to_string());
                let _ = t.set_mode(mode, None);
            }
            assert!(all_sent(t.steer(go_ahead(vec![yes_in("T1")]))).is_empty());
            let _ = t.interrupt();
            if turn.is_none() {
                assert_eq!(
                    methods(&all_sent(t.on_line(&taken.to_string()))),
                    ["turn/interrupt"]
                );
            }
            let ended = json!({ "method": "turn/completed", "params": { "threadId": "T1",
                "turn": { "id": "U1", "status": "interrupted" } } });
            let after = all_sent(t.on_line(&ended.to_string()));
            assert!(!methods(&after).contains(&ALLOW), "{after:?}");
            assert!(!methods(&all_sent(t.start_turn("another"))).contains(&ALLOW));
        }

        // Codex was being told the mode first.
        let mut t = Translator::new("/w".into(), None, None, None);
        t.thread_id = Some("T1".into());
        t.set_mode(Some(PermissionMode::Auto), None);
        t.allowed = vec![yes_in("T1")];
        let params = json!({ "threadId": "T1" });
        let first = all_sent(t.begin(Pending::GoalStart, "thread/goal/set", params));
        assert_eq!(methods(&first), ["thread/settings/update"]);
        let _ = t.interrupt();
        let next = json!({ "id": first[0]["id"], "result": {} });
        assert!(!methods(&all_sent(t.on_line(&next.to_string()))).contains(&ALLOW));
        assert!(!methods(&all_sent(t.start_turn("another"))).contains(&ALLOW));
    }

    #[test]
    fn a_refused_change_and_tool_say_what_they_would_do() {
        let mut t = Translator::new("/w".into(), None, None, None);
        t.thread_id = Some("T1".into());
        let item = |item: Value| json!({ "method": "item/started", "params": { "threadId": "T1", "item": item } });
        t.on_line(
            &item(json!({ "type": "fileChange", "id": "I1", "changes": [
            { "path": "/etc/hosts", "kind": { "type": "update" }, "diff": "+127.0.0.1 here" }] }))
            .to_string(),
        );
        t.on_line(
            &item(json!({ "type": "mcpToolCall", "id": "I2", "server": "mail",
            "tool": "send", "arguments": { "to": "Ann" } }))
            .to_string(),
        );
        let patch = json!({ "type": "applyPatch", "cwd": "/w", "files": ["/etc/hosts"] });
        let tool = json!({ "type": "mcpToolCall", "server": "mail", "toolName": "send" });
        let out = t.on_line(&review("T1", "I1", "denied", patch.clone()).to_string());
        let [Out::Event(HarnessEvent::HeldBack { kind, detail, .. })] = &out[..] else {
            panic!("{out:?}")
        };
        assert_eq!(*kind, RequestKind::FileChangeApproval);
        assert!(detail["diff"].as_str().unwrap().contains("+127.0.0.1 here"));
        let out = t.on_line(&review("T1", "I2", "denied", tool.clone()).to_string());
        let [Out::Event(HarnessEvent::HeldBack { detail, .. })] = &out[..] else {
            panic!("{out:?}")
        };
        assert_eq!(detail["input"], json!({ "to": "Ann" }));
        // A helper's steps have names of their own: these aren't its.
        for (item, action) in [("I1", &patch), ("I2", &tool)] {
            let out = t.on_line(&review("helper", item, "denied", action.clone()).to_string());
            let is_notice = matches!(&out[..], [Out::Event(HarnessEvent::Notice { .. })]);
            assert!(is_notice, "{out:?}");
        }
        // What nobody knows the changes of is said, not offered.
        let out = t.on_line(&review("T1", "I9", "denied", patch).to_string());
        assert!(
            matches!(&out[..], [Out::Event(HarnessEvent::Notice { .. })]),
            "{out:?}"
        );
        // What it let through, or was stopped over, is nobody's to allow.
        for status in ["approved", "aborted", "timedOut", "inProgress"] {
            assert!(
                t.on_line(&review("T1", "I1", status, push()).to_string())
                    .is_empty()
            );
        }
    }

    #[test]
    fn modes_are_codexs_profiles() {
        let list = modes(&json!({"data": [
            {"id": ":read-only", "description": null, "allowed": true},
            {"id": ":workspace", "description": "Works here", "allowed": true},
            {"id": ":danger-full-access", "allowed": false},
            {"id": "auto", "description": null, "allowed": true},
            {"description": "no id"},
        ], "nextCursor": null}));
        let list: Vec<_> = list
            .iter()
            .map(|m| (m.id.as_deref().unwrap(), m.name.as_str(), m.level))
            .collect();
        assert_eq!(
            list,
            [
                (":read-only", "Read only", Some(PermissionMode::ReadOnly)),
                (
                    ASK_FOR_APPROVAL,
                    "Ask for approval",
                    Some(PermissionMode::AcceptEdits)
                ),
                (":workspace", "Auto", Some(PermissionMode::Auto)),
                // The person's own, whatever it is called.
                ("auto", "Auto", None),
            ]
        );
        assert!(modes(&Value::Null).is_empty());
        let full = modes(&json!({"data": [{"id": ":danger-full-access", "allowed": true}]}));
        assert_eq!(full.len(), 1);
        assert_eq!(full[0].level, Some(PermissionMode::FullAccess));
        // Picked by their level: the sandbox and approvals say those.
        for mode in usual_modes() {
            assert!(mode.id.is_none() && mode.level.is_some() && !mode.name.is_empty());
        }
    }

    #[test]
    fn codexs_modes_go_as_a_sandbox_and_the_persons_own_by_id() {
        use PermissionMode::*;
        let ask = json!("on-request");
        for (level, id, sandbox, policy, approval, who) in [
            (
                ReadOnly,
                ":read-only",
                "read-only",
                "readOnly",
                &ask,
                "user",
            ),
            (
                Auto,
                ":workspace",
                "workspace-write",
                "workspaceWrite",
                &ask,
                "auto_review",
            ),
            // The same, with the person in the reviewer's place.
            (
                AcceptEdits,
                ASK_FOR_APPROVAL,
                "workspace-write",
                "workspaceWrite",
                &ask,
                "user",
            ),
            (
                FullAccess,
                ":danger-full-access",
                "danger-full-access",
                "dangerFullAccess",
                &json!("never"),
                "user",
            ),
            // Those nobody knows: the person is asked.
            (ReadOnly, "mine", "", "", &ask, "user"),
            (ReadOnly, ":new-with-the-next-codex", "", "", &ask, "user"),
        ] {
            let mut t = Translator::new("/w".into(), None, None, None);
            t.own = Some(OwnConfig::default());
            t.set_mode(Some(level), Some(id.into()));
            let open = sent_to(&t.open_thread(), "thread/start")[0]["params"].clone();
            t.thread_id = Some("T1".into());
            let turn = sent_to(&t.start_turn("go"), "turn/start")[0]["params"].clone();
            for params in [&open, &turn] {
                assert_eq!(&params["approvalPolicy"], approval);
                assert_eq!(params["approvalsReviewer"], who);
                // Never both.
                let by_id = params.get("permissions").and_then(Value::as_str);
                assert_eq!(by_id, sandbox.is_empty().then_some(id));
            }
            if sandbox.is_empty() {
                assert!(open.get("sandbox").is_none() && turn.get("sandboxPolicy").is_none());
            } else {
                assert_eq!(open["sandbox"], sandbox);
                assert_eq!(turn["sandboxPolicy"], json!({ "type": policy }));
            }
        }
    }

    /// `turn` with what is sent ahead of it, each taken by Codex.
    fn runs(t: &mut Translator, text: &str) -> Vec<Value> {
        let mut asked = Vec::new();
        let mut out = VecDeque::from(t.start_turn(text));
        while let Some(next) = out.pop_front() {
            let request = match next {
                Out::Send(request) => request,
                Out::Event(HarnessEvent::Notice { text, .. }) => panic!("{text}"),
                _ => continue,
            };
            asked.push(request.clone());
            if request["method"] == "turn/start" {
                break;
            }
            out.extend(t.on_value(&json!({ "id": request["id"], "result": {} })));
        }
        let ended =
            json!({ "method": "turn/completed", "params": { "turn": { "status": "completed" } } });
        t.on_value(&ended);
        asked
    }

    /// The network, the folders and all else the person's settings add to work
    /// in a folder.
    #[test]
    fn work_in_the_folder_has_what_the_persons_settings_add() {
        let table = json!({ "writable_roots": ["/more"], "network_access": true,
            "exclude_slash_tmp": false, "new_with_the_next_codex": 1, "unset": null });
        let full = json!({ "type": "workspaceWrite", "writableRoots": ["/more"],
            "networkAccess": true, "excludeSlashTmp": false, "newWithTheNextCodex": 1 });
        for (names, policy) in [
            (Value::Null, &full),
            // Then Codex itself leaves the table out.
            (json!(":workspace"), &json!({ "type": "workspaceWrite" })),
        ] {
            let mut t = Translator::new("/w".into(), None, Some(PermissionMode::Auto), None);
            t.mode_id = Some(WORKSPACE.into());
            let config = json!({ "sandbox_workspace_write": table, "default_permissions": names });
            let answer = json!({ "result": { "config": config } });
            let (asked, _) = opens(&mut t, |_| answer.clone());
            assert_eq!(asked[2]["params"]["sandbox"], "workspace-write");
            t.thread_id = Some("T1".into());
            assert_eq!(&runs(&mut t, "go")[0]["params"]["sandboxPolicy"], policy);
            t.set_mode(Some(PermissionMode::ReadOnly), Some(":read-only".into()));
            let read_only = json!({ "type": "readOnly" });
            assert_eq!(runs(&mut t, "go")[0]["params"]["sandboxPolicy"], read_only);
        }
    }

    /// What a profile of the person's own keeps closed stays closed in Codex's
    /// modes, and is closed again after full access.
    #[test]
    fn what_the_persons_profile_closes_stays_closed() {
        use PermissionMode::*;
        const TELL: &str = "thread/settings/update";
        let config = json!({ "result": { "config": { "default_permissions": "mine" } } });
        let open = |mode: Option<(PermissionMode, &str)>, goes_on: bool| {
            let resume = goes_on.then(|| "T1".to_owned());
            let mut t = Translator::new("/w".into(), None, mode.map(|m| m.0), resume);
            t.mode_id = mode.map(|m| m.1.to_owned());
            let (asked, _) = opens(&mut t, |_| config.clone());
            t.thread_id = Some("T1".into());
            (t, asked[2]["params"].clone())
        };
        let methods = |asked: &[Value]| -> Vec<String> {
            let all = asked
                .iter()
                .map(|a| a["method"].as_str().unwrap().to_owned());
            all.collect()
        };
        let (auto, read_only) = ((Auto, WORKSPACE), (ReadOnly, ":read-only"));
        for (mode, sandbox) in [(auto, "workspace-write"), (read_only, "read-only")] {
            let (mut t, opened) = open(Some(mode), false);
            assert_eq!(opened["permissions"], "mine");
            assert!(opened.get("sandbox").is_none());
            assert_eq!(methods(&runs(&mut t, "go")), ["turn/start"]);
            // A goal may go on before it is told more: not in the person's
            // profile, which may allow more than was picked.
            let (mut t, opened) = open(Some(mode), true);
            assert_eq!(opened["sandbox"], sandbox);
            assert!(opened.get("permissions").is_none());
            let asked = runs(&mut t, "go");
            assert_eq!(methods(&asked), [TELL, TELL, "turn/start"]);
        }

        let (mut t, opened) = open(None, false);
        assert!(opened.get("permissions").is_none() && opened.get("sandbox").is_none());
        t.set_mode(Some(Auto), Some(WORKSPACE.into()));
        assert_eq!(methods(&runs(&mut t, "go")), ["turn/start"]);
        // Codex keeps it closed in another profile, and after it.
        t.set_mode(Some(ReadOnly), Some("other".into()));
        assert_eq!(methods(&runs(&mut t, "go")), ["turn/start"]);
        t.set_mode(Some(AcceptEdits), Some(ASK_FOR_APPROVAL.into()));
        assert_eq!(methods(&runs(&mut t, "go")), ["turn/start"]);
        t.set_mode(Some(FullAccess), Some(":danger-full-access".into()));
        assert_eq!(methods(&runs(&mut t, "go")), ["turn/start"]);
        t.set_mode(Some(AcceptEdits), Some(ASK_FOR_APPROVAL.into()));
        let asked = runs(&mut t, "go");
        assert_eq!(methods(&asked), [TELL, TELL, "turn/start"]);
        let closes = json!({ "threadId": "T1", "permissions": "mine",
            "approvalPolicy": "on-request", "approvalsReviewer": "user" });
        assert_eq!(asked[0]["params"], closes);
        for told in &asked[1..] {
            assert_eq!(told["params"]["sandboxPolicy"]["type"], "workspaceWrite");
        }
        assert_eq!(methods(&runs(&mut t, "go")), ["turn/start"]);

        // Begun in a profile that doesn't close it, or in the one that does.
        for (id, sent) in [("other", 3), ("mine", 1)] {
            let (mut t, opened) = open(Some((ReadOnly, id)), false);
            assert_eq!(opened["permissions"], id);
            t.on_value(&json!({ "id": 3, "result": { "thread": { "id": "T1" },
                "activePermissionProfile": { "id": id } } }));
            t.set_mode(Some(Auto), Some(WORKSPACE.into()));
            assert_eq!(runs(&mut t, "go").len(), sent, "{id}");
        }

        // A goal under way, too.
        t.on_value(&json!({ "method": "thread/goal/updated",
            "params": { "threadId": "T1", "goal": { "status": "active" } } }));
        t.set_mode(Some(FullAccess), Some(":danger-full-access".into()));
        let out = t.set_mode(Some(Auto), Some(WORKSPACE.into()));
        let told: Vec<Value> = sent_to(&out, TELL).into_iter().cloned().collect();
        // At once: a turn of the goal's could start in between.
        assert_eq!(told[0]["params"]["permissions"], "mine");
        assert_eq!(told[1]["params"]["sandboxPolicy"]["type"], "workspaceWrite");
        for told in told {
            let out = t.on_value(&json!({ "id": told["id"], "result": {} }));
            assert!(out.is_empty());
        }
        // The picked mode taken back: the profile itself, not a sandbox like it.
        let ask = sent_to(&t.set_mode(None, None), "thread/start")[0]["id"].clone();
        let own = json!({ "thread": { "id": "A" }, "approvalPolicy": "on-request",
            "sandbox": { "type": "workspaceWrite" }, "activePermissionProfile": { "id": "mine" } });
        let out = t.on_value(&json!({ "id": ask, "result": own }));
        let told = &sent_to(&out, "thread/settings/update")[0]["params"];
        assert_eq!(told["permissions"], "mine");
        assert!(told.get("sandboxPolicy").is_none());
    }

    /// The person gave their profile another name while Codex runs, or it is
    /// gone. A message waits for it to be closed again; a goal under way is out
    /// of full access whatever Codex says to that.
    #[test]
    fn a_profile_renamed_meanwhile_is_read_again() {
        use PermissionMode::*;
        let config = |name: &str| json!({ "config": { "default_permissions": name } });
        let ready = || {
            let mut t = Translator::new("/w".into(), None, Some(FullAccess), None);
            t.own = Some(OwnConfig::of(&config("mine")));
            t.thread_id = Some("T1".into());
            runs(&mut t, "go");
            t
        };
        let no = |to: &Value| {
            json!({ "id": to["id"], "error": { "message":
            "default_permissions refers to undefined profile" } })
        };
        let yes = |to: &Value, result: Value| json!({ "id": to["id"], "result": result });
        let one = |out: &[Out], method: &str| sent_to(out, method)[0].clone();
        const TELL: &str = "thread/settings/update";
        // `closes` refused; the mode that went with it is taken.
        let refuse = |t: &mut Translator, both: &[Out]| {
            let sent = sent_to(both, TELL);
            let out = t.on_value(&no(sent[0]));
            assert!(t.on_value(&yes(sent[1], json!({}))).is_empty());
            out
        };
        for now in ["renamed", "mine"] {
            let mut t = ready();
            t.set_mode(Some(Auto), Some(WORKSPACE.into()));
            // Each time anew: it may be put right meanwhile.
            for _ in 0..2 {
                let both = t.start_turn("go");
                let read = one(&refuse(&mut t, &both), "config/read");
                let out = t.on_value(&yes(&read, config(now)));
                if now == "mine" {
                    assert!(
                        matches!(events(&out)[..], [HarnessEvent::Unsent, HarnessEvent::TurnCompleted {
                        status: TurnStatus::Failed, error: Some(e), .. }]
                        if e.contains("nothing was started"))
                    );
                    assert!(!out.iter().any(|out| matches!(out, Out::Send(_))));
                    continue;
                }
                assert_eq!(one(&out, TELL)["params"]["permissions"], now);
                let read = one(&refuse(&mut t, &out), "config/read");
                let out = t.on_value(&yes(&read, config("again")));
                let both = sent_to(&out, TELL);
                assert_eq!(both[0]["params"]["permissions"], "again");
                assert!(t.on_value(&yes(both[0], json!({}))).is_empty());
                let turn = one(&t.on_value(&yes(both[1], json!({}))), "turn/start");
                assert_eq!(turn["params"]["sandboxPolicy"]["type"], "workspaceWrite");
                break;
            }

            let mut t = ready();
            let goal = json!({ "method": "thread/goal/updated",
                "params": { "threadId": "T1", "goal": { "status": "active" } } });
            t.on_value(&goal);
            let both = t.set_mode(Some(ReadOnly), Some(":read-only".into()));
            let mode = &sent_to(&both, TELL)[1]["params"]["sandboxPolicy"];
            assert_eq!(mode["type"], "readOnly");
            let read = one(&refuse(&mut t, &both), "config/read");
            let out = t.on_value(&yes(&read, config(now)));
            if now == "renamed" {
                let both = sent_to(&out, TELL);
                assert_eq!(both[0]["params"]["permissions"], now);
                assert_eq!(both[1]["params"]["sandboxPolicy"]["type"], "readOnly");
                t.on_value(&yes(both[0], json!({})));
                t.on_value(&yes(both[1], json!({})));
            } else {
                // Not silently.
                assert!(
                    matches!(events(&out)[..], [HarnessEvent::Notice { text, .. }]
                    if text.contains("“mine”") && text.contains("undefined profile"))
                );
                assert_eq!(out.len(), 1);
            }
            assert!(t.on_value(&goal).is_empty());
        }
        // The same with a pick that is taken back.
        let own = |id: &str| {
            json!({ "thread": { "id": "A" }, "approvalPolicy": "on-request",
            "sandbox": { "type": "workspaceWrite" }, "activePermissionProfile": { "id": id } })
        };
        for (now, starts) in [("renamed", true), ("mine", false)] {
            let mut t = ready();
            t.set_mode(None, None);
            let ask = one(&t.start_turn("go"), "thread/start");
            let turn = one(&t.on_value(&yes(&ask, own("mine"))), "turn/start");
            let ask = one(&t.on_value(&no(&turn)), "thread/start");
            let turn = one(&t.on_value(&yes(&ask, own(now))), "turn/start");
            assert_eq!(turn["params"]["permissions"], now);
            assert_eq!(turn["params"]["input"][0]["text"], "go");
            let answer = if starts {
                yes(&turn, json!({}))
            } else {
                no(&turn)
            };
            assert!(sent_to(&t.on_value(&answer), "thread/start").is_empty());
        }
    }

    /// What else comes while a goal is put into another mode.
    #[test]
    fn a_goal_s_new_mode_and_what_comes_meanwhile() {
        use PermissionMode::*;
        const TELL: &str = "thread/settings/update";
        let goal = json!({ "method": "thread/goal/updated",
            "params": { "threadId": "T1", "goal": { "status": "active" } } });
        let ready = || {
            let mut t = Translator::new("/w".into(), None, Some(FullAccess), None);
            t.own = Some(OwnConfig::of(
                &json!({ "config": { "default_permissions": "mine" } }),
            ));
            t.thread_id = Some("T1".into());
            runs(&mut t, "go");
            t.on_value(&goal);
            t
        };
        let yes = |to: &Value, result: Value| json!({ "id": to["id"], "result": result });
        let no = |to: &Value, why: &str| json!({ "id": to["id"], "error": { "message": why } });
        let renamed = json!({ "config": { "default_permissions": "renamed" } });
        let reads = |t: &mut Translator| t.set_mode(Some(ReadOnly), Some(":read-only".into()));
        let one = |out: &[Out], method: &str| sent_to(out, method)[0].clone();

        // A turn it starts in between may run in the person's profile, so
        // nothing is written into it.
        let mut t = ready();
        let both = reads(&mut t);
        let both = sent_to(&both, TELL);
        t.on_value(&yes(both[0], json!({})));
        t.turn_runs("U1");
        assert!(t.turn_allows_more());
        // The mode refused: said once, and not tried for ever.
        let out = t.on_value(&no(both[1], "not that"));
        assert!(
            matches!(events(&out)[..], [HarnessEvent::Notice { text, .. }]
            if text.contains("not that"))
        );
        assert!(t.on_value(&goal).is_empty());
        assert_eq!(t.codex_modes[0].1.1.as_deref(), Some("mine"));

        // The settings can't be read, either: that is the reason said.
        let mut t = ready();
        let both = reads(&mut t);
        let read = t.on_value(&no(sent_to(&both, TELL)[0], "undefined profile"));
        let out = t.on_value(&no(&one(&read, "config/read"), "a slip"));
        assert!(
            matches!(events(&out)[..], [HarnessEvent::Notice { text, .. }]
            if text.contains("a slip"))
        );

        // A message sent before Codex refused the old name goes out with the
        // new one.
        let mut t = ready();
        let first = reads(&mut t);
        let second = t.start_turn("/review");
        let read = t.on_value(&no(sent_to(&first, TELL)[0], "undefined profile"));
        t.on_value(&yes(&one(&read, "config/read"), renamed.clone()));
        let read = t.on_value(&no(sent_to(&second, TELL)[0], "undefined profile"));
        let out = t.on_value(&yes(&one(&read, "config/read"), renamed.clone()));
        let both = sent_to(&out, TELL);
        assert_eq!(both[0]["params"]["permissions"], "renamed");
        t.on_value(&yes(both[0], json!({})));
        one(&t.on_value(&yes(both[1], json!({}))), "review/start");

        // Not allowed by their organization: said once, not for each.
        let mut t = ready();
        let first = reads(&mut t);
        let second = t.start_turn("/review");
        for (both, notices) in [(&first, 1), (&second, 0)] {
            let why = "`permission_profile` is disallowed by requirements";
            let out = t.on_value(&no(sent_to(both, TELL)[0], why));
            assert_eq!((events(&out).len(), out.len()), (notices, notices));
        }
        let told = sent_to(&second, TELL)[1];
        one(&t.on_value(&yes(told, json!({}))), "review/start");

        // Their profile is gone, and there are others: nothing is closed by
        // them, and the message isn't held up.
        let mut t = ready();
        t.set_model(Some("m".into()));
        let first = reads(&mut t);
        assert_eq!(sent_to(&first, TELL)[0]["params"]["model"], "m");
        let both = t.start_turn("/review");
        let read = t.on_value(&no(sent_to(&both, TELL)[0], "undefined profile"));
        let none = format!("config defines profiles but {NO_USUAL_PROFILE}");
        let out = t.on_value(&no(&one(&read, "config/read"), &none));
        let told = one(&out, TELL);
        assert_eq!(told["params"]["sandboxPolicy"]["type"], "readOnly");
        one(&t.on_value(&yes(&told, json!({}))), "review/start");

        // Stopped while the settings are read again: it isn't sent.
        for answer in [
            renamed,
            json!({ "config": { "default_permissions": "mine" } }),
        ] {
            let mut t = ready();
            t.goal_active = false;
            reads(&mut t);
            let both = t.start_turn("go");
            let read = t.on_value(&no(sent_to(&both, TELL)[0], "undefined profile"));
            t.interrupt();
            assert!(
                t.on_value(&yes(&one(&read, "config/read"), answer))
                    .is_empty()
            );
        }

        // The pick taken back, and Codex can't say what it has by itself.
        let mut t = ready();
        let ask = one(&t.set_mode(None, None), "thread/start");
        let out = t.on_value(&no(&ask, "no"));
        assert!(
            matches!(events(&out)[..], [HarnessEvent::Notice { text, .. }]
            if text.contains("“mine”"))
        );
        // Or it says that it isn't in their profile.
        let mut t = ready();
        let ask = one(&t.set_mode(None, None), "thread/start");
        let own = json!({ "thread": { "id": "A" }, "approvalPolicy": "on-request",
            "sandbox": { "type": "readOnly" }, "activePermissionProfile": null });
        let out = t.on_value(&yes(&ask, own));
        assert!(
            matches!(events(&out)[..], [HarnessEvent::Notice { text, .. }]
            if text.contains("“mine”"))
        );
        assert_eq!(t.own_profile(), None);
    }

    /// Nothing runs on the strength of a profile Codex hasn't taken yet, nor
    /// in it where less was picked.
    #[test]
    fn a_profile_counts_once_codex_took_it() {
        use PermissionMode::*;
        const TELL: &str = "thread/settings/update";
        let ready = || {
            let mut t = Translator::new("/w".into(), None, Some(FullAccess), None);
            t.own = Some(OwnConfig::of(
                &json!({ "config": { "default_permissions": "mine" } }),
            ));
            t.thread_id = Some("T1".into());
            runs(&mut t, "go");
            t
        };
        let yes = |to: &Value| json!({ "id": to["id"], "result": {} });
        let no = |to: &Value| json!({ "id": to["id"], "error": { "message": "no" } });
        let one = |out: &[Out], method: &str| sent_to(out, method)[0].clone();
        let goal = json!({ "method": "thread/goal/updated",
            "params": { "threadId": "T1", "goal": { "status": "active" } } });
        let (auto, reads) = (Some(WORKSPACE.into()), Some(":read-only".to_owned()));

        // Stopped while it waits for that: the next message waits, too.
        let mut t = ready();
        t.set_mode(Some(Auto), auto.clone());
        let first = t.start_turn("go");
        t.interrupt();
        let again = t.start_turn("another");
        assert_eq!(one(&again, TELL)["params"]["permissions"], "mine");
        for told in sent_to(&first, TELL) {
            assert!(t.on_value(&yes(told)).is_empty());
        }
        assert!(t.on_value(&yes(sent_to(&again, TELL)[0])).is_empty());
        let turn = one(&t.on_value(&yes(sent_to(&again, TELL)[1])), "turn/start");
        assert_eq!(turn["params"]["input"][0]["text"], "another");

        // Full access again meanwhile: it isn't closed by an answer from before.
        let mut t = ready();
        t.on_value(&goal);
        let both = t.set_mode(Some(Auto), auto.clone());
        let full = Some(":danger-full-access".into());
        let told = one(&t.set_mode(Some(FullAccess), full), TELL);
        for told in sent_to(&both, TELL).into_iter().chain([&told]) {
            t.on_value(&yes(told));
        }
        let closes = one(&t.set_mode(Some(Auto), auto), TELL);
        assert_eq!(closes["params"]["permissions"], "mine");

        // Refused for a goal, it is asked for again before a message.
        let mut t = ready();
        t.on_value(&goal);
        let both = t.set_mode(Some(ReadOnly), reads);
        let read = one(&t.on_value(&no(sent_to(&both, TELL)[0])), "config/read");
        t.on_value(&yes(sent_to(&both, TELL)[1]));
        t.on_value(&no(&read));
        let both = t.start_turn("/review");
        let [closes, told] = sent_to(&both, TELL)[..] else {
            panic!("{both:?}")
        };
        assert_eq!(closes["params"]["permissions"], "mine");
        assert_eq!(told["params"]["sandboxPolicy"]["type"], "readOnly");
        t.on_value(&yes(closes));
        one(&t.on_value(&yes(told)), "review/start");

        // The pick taken back, and Codex can't say what it has by itself: what
        // the profile closes would stay open.
        let mut t = ready();
        t.set_mode(None, None);
        for _ in 0..2 {
            let ask = one(&t.start_turn("go"), "thread/start");
            let out = t.on_value(&no(&ask));
            assert!(matches!(
                events(&out)[..],
                [
                    HarnessEvent::Unsent,
                    HarnessEvent::TurnCompleted {
                        status: TurnStatus::Failed,
                        ..
                    }
                ]
            ));
            assert!(!out.iter().any(|out| matches!(out, Out::Send(_))));
        }
    }

    /// An organization may not allow what the person's settings add: then the
    /// mode goes without.
    #[test]
    fn a_folder_s_settings_that_are_not_allowed_are_left_out() {
        let no = |to: &Value| {
            json!({ "id": to["id"], "error": { "message":
            "sandboxPolicy exceeds the built-in permissions." } })
        };
        let table = json!({ "network_access": true, "writable_roots": ["/more"],
            "exclude_slash_tmp": true, "type": "dangerFullAccess" });
        let table = json!({ "config": { "sandbox_workspace_write": table } });
        for (says, method) in [("go", "turn/start"), ("/goal x", "thread/settings/update")] {
            let mut t = Translator::new("/w".into(), None, Some(PermissionMode::Auto), None);
            t.own = Some(OwnConfig::of(&table));
            t.thread_id = Some("T1".into());
            let first = sent_to(&t.start_turn(says), method)[0].clone();
            assert_eq!(first["params"]["sandboxPolicy"]["networkAccess"], true);
            let again = sent_to(&t.on_value(&no(&first)), method)[0].clone();
            // What closes more is allowed, and stays.
            let less = json!({ "type": "workspaceWrite", "excludeSlashTmp": true });
            assert_eq!(again["params"]["sandboxPolicy"], less);
            assert_eq!(again["params"]["input"], first["params"]["input"]);
            // Not for ever.
            let out = t.on_value(&no(&again));
            assert!(!out.iter().any(|out| matches!(out, Out::Send(_))));
        }
    }

    /// Nor may it allow the person's profile. Codex by itself then uses another,
    /// so a message isn't held up for it, but that is said, once.
    #[test]
    fn a_profile_their_organization_does_not_allow_stops_nothing() {
        const TELL: &str = "thread/settings/update";
        let no = "invalid thread settings override: Configured value for `permission_profile` is \
            disallowed by requirements; falling back from `mine` to required value `:workspace`.";
        for (resume, instead) in [
            (None, json!({ "id": ":workspace" })),
            // So it says where the profile's sandbox isn't allowed.
            (None, Value::Null),
            (Some("T1".to_owned()), Value::Null),
        ] {
            let mut t = Translator::new("/w".into(), None, Some(PermissionMode::Auto), resume);
            t.mode_id = Some(WORKSPACE.into());
            let config = json!({ "config": { "default_permissions": "mine" } });
            let (asked, _) = opens(&mut t, |_| json!({ "result": config }));
            t.on_value(
                &json!({ "id": asked[2]["id"], "result": { "thread": { "id": "T1" },
                "activePermissionProfile": instead } }),
            );
            let both = t.start_turn("go");
            let [closes, told] = sent_to(&both, TELL)[..] else {
                panic!("{both:?}")
            };
            let out = t.on_value(&json!({ "id": closes["id"], "error": { "message": no } }));
            assert!(
                matches!(events(&out)[..], [HarnessEvent::Notice { text, .. }]
                if text.contains("“mine”"))
            );
            assert_eq!(out.len(), 1);
            let out = t.on_value(&json!({ "id": told["id"], "result": {} }));
            assert_eq!(sent_to(&out, "turn/start").len(), 1);
            let ended = json!({ "method": "turn/completed",
                "params": { "turn": { "status": "completed" } } });
            t.on_value(&ended);
            assert_eq!(runs(&mut t, "go").len(), 1);
        }
    }

    /// With settings Codex can't read it opens nothing by itself; in a mode of
    /// ours it would, with all open that they close. An older Codex doesn't
    /// know the question, and goes on.
    #[test]
    fn settings_that_can_not_be_read_open_nothing() {
        let missing = json!({ "code": -32603, "message":
            "failed to resolve feature override precedence: default_permissions requires a table" });
        let wrong = json!({ "code": -32603, "message":
            "invalid configuration: unknown variant `x`, expected one of `read-only`" });
        let older = json!({ "code": -32600, "message":
            "Invalid request: unknown variant `config/read`, expected one of `initialize`" });
        let oldest = json!({ "code": -32601, "message": "method not found" });
        // Then nothing is closed that could be left open.
        let none = json!({ "code": -32603, "message": "failed to resolve feature override \
            precedence: config defines `[permissions]` profiles but does not set `default_permissions`" });
        for (error, opens) in [
            (missing, false),
            (wrong, false),
            (older, true),
            (oldest, true),
            (none, true),
        ] {
            for method in ["thread/start", "thread/resume"] {
                let resume = (method == "thread/resume").then(|| "T1".to_owned());
                let mut t = Translator::new("/w".into(), None, Some(PermissionMode::Auto), resume);
                t.initialize();
                t.start_turn_with("go", &[]);
                let out = t.on_value(&json!({ "id": 1, "result": {} }));
                let read = sent_to(&out, "config/read")[0]["id"].clone();
                let out = t.on_value(&json!({ "id": read, "error": error }));
                assert_eq!(sent_to(&out, method).len(), usize::from(opens), "{error}");
                if opens {
                    continue;
                }
                let why = error["message"].as_str().unwrap();
                assert!(
                    matches!(events(&out)[..], [HarnessEvent::Unsent, HarnessEvent::TurnCompleted {
                    status: TurnStatus::Failed, error: Some(e), .. }] if e.contains(why))
                );
                // Put right since.
                let read = sent_to(&t.start_turn_with("go", &[]), "config/read")[0]["id"].clone();
                let out = t.on_value(&json!({ "id": read, "result": { "config": {} } }));
                assert_eq!(sent_to(&out, method).len(), 1);
            }
        }
    }

    /// A conversation nobody picked a mode for isn't given up because the
    /// profile it was in is gone from the person's settings.
    #[test]
    fn a_conversation_goes_on_without_the_profile_it_was_in() {
        for method in ["thread/resume", "thread/fork"] {
            let resume = (method == "thread/resume").then(|| "T1".to_owned());
            let mut t = Translator::new("/w".into(), None, None, resume.clone());
            t.fork_from = resume.is_none().then(|| "T1".to_owned());
            t.own = Some(OwnConfig::default());
            t.initialize();
            let out = t.on_value(&json!({ "id": 1, "result": {} }));
            let first = sent_to(&out, method)[0]["id"].clone();
            let gone = "Could not load saved permission profile `mine`: \
                default_permissions refers to undefined profile `mine`.";
            let out = t.on_value(&json!({ "id": first, "error": { "message": gone } }));
            let ask = sent_to(&out, "thread/start")[0].clone();
            assert!(
                matches!(events(&out)[..], [HarnessEvent::Notice { text, .. }]
                if text.contains("may allow more"))
            );
            assert_eq!(ask["params"]["ephemeral"], true);
            let own = json!({ "thread": { "id": "A" }, "approvalPolicy": "on-request",
                "sandbox": { "type": "workspaceWrite" }, "activePermissionProfile": { "id": "new" } });
            let out = t.on_value(&json!({ "id": ask["id"], "result": own }));
            let again = sent_to(&out, method)[0];
            assert_eq!(again["params"]["threadId"], "T1");
            assert_eq!(again["params"]["permissions"], "new");
            // Refused again, it isn't tried for ever.
            let id = again["id"].clone();
            let out = t.on_value(&json!({ "id": id, "error": { "message": gone } }));
            assert!(sent_to(&out, method).is_empty());
        }
    }

    /// However a conversation is opened, it is in the picked mode.
    #[test]
    fn a_picked_mode_opens_every_conversation() {
        let auto = Some(PermissionMode::Auto);
        for (level, id, who) in [
            (auto, None, "auto_review"),
            (auto, Some(":workspace"), "auto_review"),
            (Some(PermissionMode::AskAll), None, "user"),
            (Some(PermissionMode::ReadOnly), Some("mine"), "user"),
        ] {
            for (resume, fork) in [(None, None), (Some("T1"), None), (None, Some("T1"))] {
                let mut t = Translator::new("/w".into(), None, level, resume.map(str::to_owned));
                t.own = Some(OwnConfig::default());
                t.fork_from = fork.map(str::to_owned);
                t.mode_id = id.map(str::to_owned);
                let out = t.open_thread();
                let [Out::Send(open)] = &out[..] else {
                    panic!("{out:?}")
                };
                assert_eq!(open["params"]["approvalsReviewer"], who, "{open}");
                let by_id = id.filter(|id| !is_codexs(id));
                assert_eq!(open["params"]["permissions"].as_str(), by_id, "{open}");
                assert_eq!(
                    open["params"].get("sandbox").is_some(),
                    by_id.is_none(),
                    "{open}"
                );
            }
        }
    }

    /// A goal under way hears of another profile, also one that allows as
    /// much.
    #[test]
    fn a_goal_is_told_of_another_profile() {
        let mut t = Translator::new("/w".into(), None, Some(PermissionMode::ReadOnly), None);
        t.mode_id = Some("mine".into());
        t.thread_id = Some("T1".into());
        t.on_value(&json!({"method": "thread/goal/updated",
            "params": {"threadId": "T1", "goal": {"status": "active"}}}));
        let before = t.picks();
        t.set_mode(Some(PermissionMode::ReadOnly), Some("other".into()));
        assert!(t.picks() != before);
    }

    /// Codex keeps who answers its questions from one mode to the next.
    #[test]
    fn the_person_is_asked_again_after_the_automatic_mode() {
        let mode = Some(PermissionMode::Auto);
        let mut t = Translator::new("/w".into(), None, mode, None);
        t.thread_id = Some("T1".into());
        for (level, who) in [
            (PermissionMode::AskAll, "user"),
            (PermissionMode::Auto, "auto_review"),
            (PermissionMode::AcceptEdits, "user"),
            (PermissionMode::ReadOnly, "user"),
        ] {
            t.set_mode(Some(level), None);
            let mut params = json!({});
            assert!(t.choose_for_turns(&mut params));
            assert_eq!(params["approvalsReviewer"], who, "{level:?}");
            assert!(params.get("permissions").is_none());
        }
        // Back to what Codex has by itself.
        t.defaults = Some(
            json!({"approvalPolicy": "on-request", "approvalsReviewer": "own",
            "sandbox": {"type": "readOnly"}}),
        );
        t.set_mode(None, None);
        for take in [
            Translator::choose_for_turns,
            |t: &Translator, p: &mut Value| {
                t.choose(p);
                true
            },
        ] {
            let mut params = json!({});
            take(&t, &mut params);
            assert_eq!(params["approvalsReviewer"], "own");
        }
    }

    /// What sets Codex to work without a `turn/start` of ours runs with the
    /// mode picked last, not the one of the turn before.
    #[test]
    fn a_goal_or_a_review_runs_with_the_picked_mode() {
        let only = |out: &[Out]| {
            let sent: Vec<Value> = out
                .iter()
                .filter_map(|o| match o {
                    Out::Send(v) => Some(v.clone()),
                    _ => None,
                })
                .collect();
            let [v] = sent.as_slice() else {
                panic!("{sent:?}")
            };
            v.clone()
        };
        for (command, method) in [
            ("/goal make the tests pass", "thread/goal/set"),
            ("/goal resume", "thread/goal/set"),
            ("/review", "review/start"),
        ] {
            let mode = Some(PermissionMode::FullAccess);
            let mut t = Translator::new("/w".into(), Some("m".into()), mode, None);
            t.thread_id = Some("T1".into());
            t.effort = Some("high".into());
            assert!(
                t.set_permission_mode(Some(PermissionMode::ReadOnly))
                    .is_empty()
            );
            let settings = only(&t.start_turn(command));
            assert_eq!(settings["method"], "thread/settings/update");
            assert_eq!(
                settings["params"],
                json!({"threadId": "T1", "model": "m", "effort": "high",
                    "approvalPolicy": "untrusted", "approvalsReviewer": "user",
                    "sandboxPolicy": {"type": "readOnly"}})
            );
            let taken = json!({"id": settings["id"], "result": {}});
            assert_eq!(only(&t.on_value(&taken))["method"], method);

            // Refused: nothing starts, and the thread says why.
            t.set_effort(Some("low".into()));
            let settings = only(&t.start_turn(command));
            let refused = json!({"id": settings["id"], "error": {"message": "unknown method"}});
            let out = t.on_value(&refused);
            assert!(!out.iter().any(|o| matches!(o, Out::Send(_))));
            assert!(
                matches!(events(&out)[..], [HarnessEvent::Unsent, HarnessEvent::TurnCompleted { error: Some(e), .. }]
                if e.contains("nothing was started: unknown method"))
            );

            // Another pick meanwhile goes first, too.
            let settings = only(&t.start_turn(command));
            t.set_permission_mode(Some(PermissionMode::AskAll));
            let taken = json!({"id": settings["id"], "result": {}});
            let again = only(&t.on_value(&taken));
            assert_eq!(again["method"], "thread/settings/update");
            assert_eq!(again["params"]["sandboxPolicy"]["type"], "workspaceWrite");

            // Stopped meanwhile: nothing starts, nor what was written into it.
            t.steer_with("only the login", &[]);
            assert!(matches!(events(&t.interrupt())[..], [
                HarnessEvent::Unsent,
                HarnessEvent::TurnCompleted { status: TurnStatus::Interrupted, .. },
                HarnessEvent::Notice { text, .. },
            ] if text == "Not sent: only the login"));
            assert!(
                t.on_value(&json!({"id": again["id"], "result": {}}))
                    .is_empty()
            );
        }

        // A goal it is at hears of a new pick at once.
        let mut t = Translator::new("/w".into(), None, None, None);
        t.thread_id = Some("T1".into());
        t.on_value(&json!({"method": "thread/goal/updated",
            "params": {"threadId": "T1", "goal": {"status": "active"}}}));
        let told = only(&t.set_permission_mode(Some(PermissionMode::ReadOnly)));
        assert_eq!(told["method"], "thread/settings/update");
        assert_eq!(told["params"]["approvalPolicy"], "untrusted");
        let told = only(&t.set_effort(Some("low".into())));
        assert_eq!(told["params"]["effort"], "low");

        // One picked before Codex says it is at the goal, too.
        let mut t = Translator::new("/w".into(), None, None, None);
        t.thread_id = Some("T1".into());
        let goal = only(&t.start_turn("/goal make the tests pass"));
        assert_eq!(goal["method"], "thread/goal/set");
        assert!(
            t.set_permission_mode(Some(PermissionMode::ReadOnly))
                .is_empty()
        );
        let told = only(&t.on_value(&json!({"method": "thread/goal/updated",
            "params": {"threadId": "T1", "goal": {"status": "active"}}})));
        assert_eq!(told["params"]["approvalPolicy"], "untrusted");
    }

    /// Codex keeps the last mode it was given; its own is asked for when the
    /// picked one is taken back.
    #[test]
    fn a_mode_taken_back_leaves_codexs_own() {
        let own = json!({"model": "own", "reasoningEffort": null, "approvalPolicy": "on-request",
            "sandbox": {"type": "readOnly", "networkAccess": false}});
        let sends = |out: Vec<Out>| -> Vec<Value> {
            out.into_iter()
                .filter_map(|o| match o {
                    Out::Send(v) => Some(v),
                    _ => None,
                })
                .collect()
        };
        for resumed in [false, true] {
            let mode = (!resumed).then_some(PermissionMode::FullAccess);
            let mut t = Translator::new("/w".into(), Some("m".into()), mode, None);
            t.own = Some(OwnConfig::default());
            t.thread_id = Some("T1".into());
            t.left_mode = resumed;
            if !resumed {
                assert_eq!(sends(t.start_turn("go"))[0]["method"], "turn/start");
                t.on_line(r#"{"method":"turn/started","params":{"turn":{"id":"U"}}}"#);
                t.on_line(
                    r#"{"method":"turn/completed","params":{"turn":{"id":"U","status":"completed"}}}"#,
                );
                assert!(t.set_permission_mode(None).is_empty());
            }
            let ask = sends(t.start_turn("go on")).remove(0);
            assert_eq!(ask["method"], "thread/start");
            assert_eq!(ask["params"], json!({"cwd": "/w", "ephemeral": true}));
            // What is said about the thread only asked with is no subagent's.
            t.unclaimed.push_back("spawn".into());
            t.on_value(
                &json!({"method": "thread/started", "params": {"thread": {"id": "A", "ephemeral": true}}}),
            );
            t.on_value(
                &json!({"method": "mcpServer/startupStatus/updated", "params": {"threadId": "A"}}),
            );
            assert_eq!(t.unclaimed.len(), 1);
            let mut answer = own.clone();
            answer["thread"] = json!({"id": "A"});
            let out = sends(t.on_value(&json!({"id": ask["id"], "result": answer})));
            assert_eq!(out[0]["method"], "thread/unsubscribe");
            assert_eq!(out[0]["params"]["threadId"], "A");
            assert_eq!(out[1]["method"], "turn/start");
            let params = &out[1]["params"];
            assert_eq!(params["threadId"], "T1");
            assert_eq!(params["model"], "m");
            assert_eq!(params["approvalPolicy"], "on-request");
            assert_eq!(params["sandboxPolicy"], own["sandbox"]);
            // Asked once, and a picked mode counts again.
            t.set_permission_mode(Some(PermissionMode::FullAccess));
            let out = sends(t.start_turn("/goal x"));
            assert_eq!(out[0]["params"]["approvalPolicy"], "never");
            // A goal hears of it at once.
            t.on_value(&json!({"method": "thread/goal/updated",
                "params": {"threadId": "T1", "goal": {"status": "active"}}}));
            let out = sends(t.set_permission_mode(None));
            assert_eq!(out[0]["method"], "thread/settings/update");
            assert_eq!(out[0]["params"]["approvalPolicy"], "on-request");
        }
        // A thread that began with nothing picked has said it already.
        let mut t = Translator::new("/w".into(), None, None, None);
        t.own = Some(OwnConfig::default());
        t.initialize();
        let open = sends(t.on_line(r#"{"id":1,"result":{}}"#)).remove(1);
        let mut answer = own.clone();
        answer["thread"] = json!({"id": "T1"});
        t.on_value(&json!({"id": open["id"], "result": answer}));
        t.set_permission_mode(Some(PermissionMode::FullAccess));
        t.set_permission_mode(None);
        let out = sends(t.start_turn("go"));
        assert_eq!(out[0]["method"], "turn/start");
        assert_eq!(out[0]["params"]["approvalPolicy"], "on-request");
        assert!(out[0]["params"].get("model").is_none());
        // Codex can't say: it asks first, as such a thread is taken to.
        let mut t = Translator::new("/w".into(), None, None, None);
        t.own = Some(OwnConfig::default());
        t.thread_id = Some("T1".into());
        t.left_mode = true;
        let ask = sends(t.start_turn("go")).remove(0);
        let out = t.on_value(&json!({"id": ask["id"], "error": {"message": "no"}}));
        assert!(matches!(events(&out)[..], [HarnessEvent::Notice { .. }]));
        let turn = sends(out).remove(0);
        assert_eq!(turn["params"]["approvalPolicy"], "untrusted");
        assert_eq!(turn["params"]["sandboxPolicy"]["type"], "workspaceWrite");
    }

    /// A conversation that goes on by itself once it is open is opened in
    /// Codex's own mode, not in the one taken back.
    #[test]
    fn a_conversation_is_opened_in_codexs_own_mode() {
        for (fork, reviewer) in [
            (false, None),
            (true, None),
            (false, Some("own")),
            (true, Some("own")),
        ] {
            let resume = (!fork).then(|| "T1".to_owned());
            let mut t = Translator::new("/w".into(), None, None, resume);
            t.own = Some(OwnConfig::default());
            t.fork_from = fork.then(|| "T1".to_owned());
            t.left_mode = true;
            t.start_turn("go");
            t.initialize();
            let sent = |out: Vec<Out>| -> Vec<Value> {
                out.into_iter()
                    .filter_map(|o| match o {
                        Out::Send(v) if v.get("id").is_some() => Some(v),
                        _ => None,
                    })
                    .collect()
            };
            let ask = sent(t.on_line(r#"{"id":1,"result":{}}"#));
            assert_eq!(ask.len(), 1);
            assert_eq!(ask[0]["params"]["ephemeral"], true);
            let who = reviewer.unwrap_or("user");
            let out = sent(t.on_value(&json!({"id": ask[0]["id"], "result": {
                "thread": {"id": "A"}, "approvalPolicy": "on-request", "approvalsReviewer": reviewer,
                "sandbox": {"type": "workspaceWrite", "networkAccess": true}}})));
            let open = out.last().unwrap();
            let method = if fork { "thread/fork" } else { "thread/resume" };
            assert_eq!(open["method"], method);
            assert_eq!(open["params"]["approvalPolicy"], "on-request");
            assert_eq!(open["params"]["approvalsReviewer"], who);
            assert_eq!(open["params"]["sandbox"], "workspace-write");
            let answer = json!({"id": open["id"], "result": {"thread": {"id": "T1"}}});
            let out = sent(t.on_value(&answer));
            let turn = out.iter().find(|v| v["method"] == "turn/start").unwrap();
            assert_eq!(turn["params"]["sandboxPolicy"]["networkAccess"], true);
            assert_eq!(turn["params"]["approvalsReviewer"], who);
        }
    }

    /// A pick is said to a goal once, and Codex asked for its own once,
    /// however often the goal is reported.
    #[test]
    fn a_goal_reported_again_is_told_nothing_twice() {
        let goal = json!({"method": "thread/goal/updated",
            "params": {"threadId": "T1", "goal": {"status": "active"}}});
        let mut t = Translator::new("/w".into(), None, None, None);
        t.thread_id = Some("T1".into());
        t.on_value(&goal);
        let told = t.set_permission_mode(Some(PermissionMode::ReadOnly));
        let id = sent(&told, "thread/settings/update").unwrap()["id"].clone();
        let out = t.on_value(&json!({"id": id, "error": {"message": "no"}}));
        assert!(matches!(events(&out)[..], [HarnessEvent::Notice { .. }]));
        assert!(t.on_value(&goal).is_empty());
        let asked = t.set_permission_mode(None);
        assert!(sent(&asked, "thread/start").is_some());
        assert!(t.on_value(&goal).is_empty());
        // What Codex didn't take isn't relied on.
        t.set_permission_mode(Some(PermissionMode::ReadOnly));
        let out = t.start_turn("/review");
        assert!(sent(&out, "review/start").is_none());
        assert!(sent(&out, "thread/settings/update").is_some());
    }

    /// Codex's own turn came before a message that still waited here.
    #[test]
    fn a_stop_takes_back_what_waits_behind_codexs_own_turn() {
        let mut t = Translator::new("/w".into(), None, None, None);
        t.thread_id = Some("T1".into());
        t.left_mode = true;
        let ask = t.start_turn("and this");
        let id = sent(&ask, "thread/start").unwrap()["id"].clone();
        t.on_line(r#"{"method":"turn/started","params":{"turn":{"id":"G"}}}"#);
        let out = t.interrupt();
        assert!(sent(&out, "turn/interrupt").is_some());
        assert!(matches!(events(&out)[..],
            [HarnessEvent::Notice { text, .. }] if text == "Not sent: and this"));
        let out = t.on_value(&json!({"id": id, "result": {"thread": {"id": "A"}}}));
        assert!(sent(&out, "turn/start").is_none());

        // A stop of a turn that only showed the goal is over with it.
        let mut t = Translator::new("/w".into(), None, None, None);
        t.thread_id = Some("T1".into());
        let out = t.start_turn("/goal");
        let id = sent(&out, "thread/goal/get").unwrap()["id"].clone();
        assert!(t.interrupt().is_empty());
        t.on_value(&json!({"id": id, "result": {"goal": null}}));
        let out = t.on_line(r#"{"method":"turn/started","params":{"turn":{"id":"G"}}}"#);
        assert!(sent(&out, "turn/interrupt").is_none());
    }

    #[test]
    fn a_goal_or_a_command_left_running_keeps_codex() {
        let mut t = Translator::new("/w".into(), None, None, None);
        t.thread_id = Some("T1".into());
        let holds = |out: &[Out]| -> Vec<bool> {
            events(out)
                .iter()
                .filter_map(|e| match e {
                    HarnessEvent::Holds(on) => Some(*on),
                    _ => None,
                })
                .collect()
        };
        let goal = |status: &str| {
            json!({"method": "thread/goal/updated",
                "params": {"threadId": "T1", "goal": {"status": status}}})
        };
        assert_eq!(holds(&t.on_value(&goal("active"))), [true]);
        assert!(holds(&t.on_value(&goal("active"))).is_empty());
        assert_eq!(holds(&t.on_value(&goal("complete"))), [false]);
        assert_eq!(holds(&t.on_value(&goal("active"))), [true]);
        let cleared = json!({"method": "thread/goal/cleared", "params": {"threadId": "T1"}});
        assert_eq!(holds(&t.on_value(&cleared)), [false]);

        // Asked after each turn, and again when a command ends.
        let asked = |out: &[Out]| {
            out.iter().find_map(|o| match o {
                Out::Send(v) if v["method"] == "thread/backgroundTerminals/list" => {
                    Some(v["id"].clone())
                }
                _ => None,
            })
        };
        let ended = json!({"method": "turn/completed",
            "params": {"turn": {"id": "U1", "status": "completed"}}});
        let command = json!({"method": "item/completed", "params": {"item": {
            "type": "commandExecution", "id": "c1", "command": "npm start", "status": "completed"}}});
        let id = asked(&t.on_value(&ended)).expect("asked after the turn");
        let running = json!({"id": id, "result": {"data": [{"processId": "1"}]}});
        assert_eq!(holds(&t.on_value(&running)), [true]);
        let id = asked(&t.on_value(&command)).expect("asked when a command ends");
        let none = json!({"id": id, "result": {"data": []}});
        assert_eq!(holds(&t.on_value(&none)), [false]);
        assert!(asked(&t.on_value(&command)).is_none());
        // Of two answers the later one counts.
        let id = asked(&t.on_value(&ended)).unwrap();
        assert_eq!(
            holds(&t.on_value(&json!({"id": id, "result": {"data": [{"processId": "1"}]}}))),
            [true]
        );
        let first = asked(&t.on_value(&command)).unwrap();
        let second = asked(&t.on_value(&command)).unwrap();
        let answer = |id: Value| json!({"id": id, "result": {"data": []}});
        assert!(t.on_value(&answer(first)).is_empty());
        assert_eq!(holds(&t.on_value(&answer(second))), [false]);
        // A Codex that can't say has nothing to report.
        let id = asked(&t.on_value(&ended)).unwrap();
        let old = json!({"id": id, "error": {"code": -32601, "message": "unknown method"}});
        assert!(t.on_value(&old).is_empty());
    }

    fn sent_to<'a>(out: &'a [Out], method: &str) -> Vec<&'a Value> {
        out.iter()
            .filter_map(|o| match o {
                Out::Send(v) if v["method"] == method => Some(v),
                _ => None,
            })
            .collect()
    }

    /// Codex takes another mode with a turn only, so what is written into one
    /// that may do more waits for the next.
    #[test]
    fn a_message_never_runs_in_a_freer_mode_than_the_picked_one() {
        use PermissionMode::*;
        for (began, picked, waits) in [
            ((Some(FullAccess), None), (Some(ReadOnly), None), true),
            ((Some(ReadOnly), None), (Some(FullAccess), None), false),
            ((Some(Auto), None), (Some(Auto), None), false),
            ((None, None), (Some(AskAll), None), true),
            ((Some(Auto), None), (None, None), true),
            // How much a profile allows compared with another nobody knows.
            ((Some(ReadOnly), Some("a")), (Some(Auto), None), true),
            (
                (Some(ReadOnly), Some("a")),
                (Some(ReadOnly), Some("b")),
                true,
            ),
            (
                (Some(ReadOnly), Some("a")),
                (Some(ReadOnly), Some("a")),
                false,
            ),
        ] {
            for id_first in [true, false] {
                let case = format!("{began:?} {picked:?} {id_first}");
                let id = |id: Option<&str>| id.map(str::to_owned);
                let mut t = Translator::new("/w".into(), None, began.0, None);
                t.mode_id = id(began.1);
                t.thread_id = Some("T1".into());
                t.defaults = Some(json!({"approvalPolicy": "on-request",
                    "sandbox": {"type": "readOnly"}}));
                let out = t.start_turn_with("go", &[]);
                let turn = sent_to(&out, "turn/start")[0]["id"].clone();
                let begun = json!({"id": turn, "result": {"turn": {"id": "U1"}}});
                if id_first {
                    t.on_value(&begun);
                    t.set_mode(picked.0, id(picked.1));
                } else {
                    t.set_mode(picked.0, id(picked.1));
                }
                // Another in between doesn't change what the turn began in.
                t.set_mode(Some(AskAll), id(Some("c")));
                t.set_mode(picked.0, id(picked.1));
                let mut out = t.steer_with("and", &[]);
                if !id_first {
                    out.extend(t.on_value(&begun));
                }
                assert_eq!(sent_to(&out, "turn/steer").is_empty(), waits, "{case}");
                let ended = json!({"method": "turn/completed",
                    "params": {"turn": {"id": "U1", "status": "completed"}}});
                let out = t.on_value(&ended);
                let next = sent_to(&out, "turn/start");
                assert_eq!(next.len(), usize::from(waits), "{case}");
                if waits {
                    assert_eq!(next[0]["params"]["input"][0]["text"], "and");
                    assert_eq!(next[0]["params"]["permissions"].as_str(), picked.1);
                    // That one runs in it, so more goes right in.
                    let id = next[0]["id"].clone();
                    t.on_value(&json!({"id": id, "result": {"turn": {"id": "U2"}}}));
                    let out = t.steer_with("more", &[]);
                    assert_eq!(sent_to(&out, "turn/steer").len(), 1, "{case}");
                }
            }
        }
        // Stopped, it is said that it never went.
        let mut t = Translator::new("/w".into(), None, Some(FullAccess), None);
        t.thread_id = Some("T1".into());
        let out = t.start_turn_with("go", &[]);
        let turn = sent_to(&out, "turn/start")[0]["id"].clone();
        t.on_value(&json!({"id": turn, "result": {"turn": {"id": "U1"}}}));
        t.set_mode(Some(ReadOnly), None);
        t.steer_with("and", &[]);
        assert!(matches!(events(&t.interrupt())[..],
            [HarnessEvent::Notice { text, .. }] if text == "Not sent: and"));
        let out = t.on_value(&json!({"method": "turn/completed",
            "params": {"turn": {"id": "U1", "status": "interrupted"}}}));
        assert!(sent_to(&out, "turn/start").is_empty());
    }

    /// A turn may be in another mode than the one that was picked when it was
    /// written: it counts what Codex was sent with it, or before it.
    #[test]
    fn what_a_turn_runs_in_is_what_codex_was_sent() {
        use PermissionMode::*;
        let ready = |mode| {
            let mut t = Translator::new("/w".into(), None, Some(mode), None);
            t.own = Some(OwnConfig::default());
            t.initialize();
            let out = t.on_value(&json!({"id": 1, "result": {}}));
            let id = sent_to(&out, "thread/start")[0]["id"].clone();
            t.on_value(&json!({"id": id, "result": {"thread": {"id": "T1"}}}));
            t
        };
        let ok = |id: &Value| json!({"id": id, "result": {}});
        let begins = |turn: &str| {
            json!({"method": "turn/started",
            "params": {"threadId": "T1", "turn": {"id": turn}}})
        };
        let goal = json!({"method": "thread/goal/updated",
            "params": {"threadId": "T1", "goal": {"status": "active"}}});

        // Picked while the talk before is still on its way in.
        for (first, then, waits) in [(ReadOnly, FullAccess, true), (FullAccess, ReadOnly, false)] {
            let mut t = ready(first);
            let handoff = HandoffContext {
                header: "H".into(),
                messages: vec![],
                inline: "H".into(),
            };
            let out = t.start_turn_with_handoff(Message::of("go", &[]), Some(handoff));
            let inject = sent_to(&out, "thread/inject_items")[0]["id"].clone();
            t.set_mode(Some(then), None);
            let out = t.on_value(&ok(&inject));
            let turn = sent_to(&out, "turn/start")[0]["id"].clone();
            t.on_value(&json!({"id": turn, "result": {"turn": {"id": "U1"}}}));
            t.set_mode(Some(ReadOnly), None);
            let out = t.steer_with("and", &[]);
            assert_eq!(sent_to(&out, "turn/steer").is_empty(), waits, "{then:?}");
        }

        // One toward a goal may have begun before Codex heard of the pick.
        for heard in [false, true] {
            let mut t = ready(FullAccess);
            let out = t.start_turn_with("/goal x", &[]);
            let set = sent_to(&out, "thread/settings/update")[0]["id"].clone();
            let out = t.on_value(&ok(&set));
            let started = sent_to(&out, "thread/goal/set")[0]["id"].clone();
            t.set_mode(Some(ReadOnly), None);
            t.steer_with("and", &[]);
            t.on_value(&ok(&started));
            let out = t.on_value(&goal);
            let set = sent_to(&out, "thread/settings/update")[0]["id"].clone();
            if heard {
                t.on_value(&ok(&set));
            }
            let out = t.on_value(&begins("U1"));
            let steers = sent_to(&out, "turn/steer").len();
            assert_eq!(steers, usize::from(heard));
        }

        // Nor is one of Codex's own taken for ours, which is on its way.
        let mut t = ready(FullAccess);
        t.on_value(&goal);
        t.set_mode(Some(ReadOnly), None);
        let out = t.start_turn_with("go", &[]);
        let turn = sent_to(&out, "turn/start")[0]["id"].clone();
        t.on_value(&begins("U1"));
        assert!(sent_to(&t.steer_with("and", &[]), "turn/steer").is_empty());
        t.on_value(&json!({"id": turn, "result": {"turn": {"id": "U2"}}}));
        assert_eq!(sent_to(&t.steer_with("and", &[]), "turn/steer").len(), 1);
    }

    /// The person said no and stop: what waited for the turn's end doesn't
    /// start another.
    #[test]
    fn a_no_that_stops_leaves_nothing_to_run() {
        let mut t = Translator::new("/w".into(), None, Some(PermissionMode::AskAll), None);
        t.thread_id = Some("T1".into());
        let out = t.start_turn_with("go", &[]);
        let turn = sent_to(&out, "turn/start")[0]["id"].clone();
        t.on_value(&json!({"id": turn, "result": {"turn": {"id": "U1"}}}));
        let ask = json!({"id": 7, "method": "item/commandExecution/requestApproval",
            "params": {"itemId": "i", "command": "touch x"}});
        let (name, ..) = card(&t.on_value(&ask));
        t.set_mode(Some(PermissionMode::ReadOnly), None);
        t.steer_with("and", &[]);
        let out = t.respond(&name, DecisionKind::DenyAndStop, None);
        let not = |e: &&&HarnessEvent| matches!(e, HarnessEvent::Notice { text, .. } if text == "Not sent: and");
        assert_eq!(events(&out).iter().filter(not).count(), 1);
        let out = t.on_value(&json!({"method": "turn/completed",
            "params": {"turn": {"id": "U1", "status": "interrupted"}}}));
        assert!(sent_to(&out, "turn/start").is_empty());
    }

    /// A conversation isn't given up because a profile is gone, nor does it
    /// go on in another mode.
    #[test]
    fn a_profile_that_is_gone_does_not_lose_the_conversation() {
        for fork in [false, true] {
            let resume = (!fork).then(|| "T1".to_owned());
            let mode = Some(PermissionMode::ReadOnly);
            let mut t = Translator::new("/w".into(), None, mode, resume);
            t.own = Some(OwnConfig::default());
            t.fork_from = fork.then(|| "T1".to_owned());
            t.mode_id = Some("gone".into());
            t.initialize();
            let method = if fork { "thread/fork" } else { "thread/resume" };
            const GONE: &str = "failed to load configuration: default_permissions requires a `[permissions]` table";
            const DENIED: &str = "failed to write rollout: permission denied (os error 13)";
            const TOO_LONG: &str = "Input exceeds the maximum length of 1048576 characters.";
            let no = |id: &Value, why| json!({"id": id, "error": {"code": -32600, "message": why}});
            let out = t.on_value(&json!({"id": 1, "result": {}}));
            let first = sent_to(&out, method)[0].clone();
            assert_eq!(first["params"]["permissions"], "gone");
            t.start_turn_with("go", &[]);
            let out = t.on_value(&no(&first["id"], GONE));
            let again = sent_to(&out, method)[0].clone();
            assert!(events(&out).is_empty());
            assert_eq!(again["params"]["threadId"], "T1");
            assert_eq!(again["params"]["sandbox"], "read-only");
            assert!(again["params"].get("permissions").is_none());
            // The turn asks for the picked one, and says what is wrong.
            let opened = json!({"id": again["id"], "result": {"thread": {"id": "T2"}}});
            let out = t.on_value(&opened);
            let turn = sent_to(&out, "turn/start")[0].clone();
            assert_eq!(turn["params"]["permissions"], "gone");
            let out = t.on_value(&no(&turn["id"], GONE));
            assert!(
                matches!(events(&out)[..], [HarnessEvent::NeedsMode, HarnessEvent::Unsent, HarnessEvent::TurnCompleted {
                status: TurnStatus::Failed, error: Some(e), .. }] if e.contains(GONE))
            );
            // What else is wrong no other mode puts right.
            for why in [TOO_LONG, DENIED] {
                let turn = sent_to(&t.start_turn_with("go", &[]), "turn/start")[0].clone();
                let out = t.on_value(&no(&turn["id"], why));
                assert!(
                    matches!(events(&out)[..], [HarnessEvent::Unsent, HarnessEvent::TurnCompleted {
                    status: TurnStatus::Failed, error: Some(e), .. }] if e.contains(why))
                );
            }
        }
        // Another picked while Codex says no: the same conversation in that.
        for (id, method) in [(None, "sandbox"), (Some("new"), "permissions")] {
            let mode = Some(PermissionMode::ReadOnly);
            let mut t = Translator::new("/w".into(), None, mode, Some("T1".into()));
            t.own = Some(OwnConfig::default());
            t.mode_id = Some("gone".into());
            t.initialize();
            let out = t.on_value(&json!({"id": 1, "result": {}}));
            let first = sent_to(&out, "thread/resume")[0]["id"].clone();
            t.set_mode(mode, id.map(str::to_owned));
            let out = t.on_value(&json!({"id": first, "error": {"message": "no such profile"}}));
            let again = sent_to(&out, "thread/resume")[0];
            assert_eq!(again["params"][method], id.unwrap_or("read-only"));
        }
        // Gone itself: that is said, not the mode that is gone.
        let mode = Some(PermissionMode::ReadOnly);
        let mut t = Translator::new("/w".into(), None, mode, Some("T1".into()));
        t.own = Some(OwnConfig::default());
        t.mode_id = Some("mine".into());
        t.initialize();
        let mut out = t.on_value(&json!({"id": 1, "result": {}}));
        for _ in 0..2 {
            let id = sent_to(&out, "thread/resume")[0]["id"].clone();
            out = t.on_value(&json!({"id": id, "error": {"message": "not found"}}));
        }
        assert!(matches!(
            &out[..],
            [Out::Event(HarnessEvent::LostChat { .. })]
        ));
    }

    /// A conversation that couldn't be started is tried again with the next
    /// message, which would wait for ever.
    #[test]
    fn a_message_after_a_failed_start_starts_it_again() {
        let mut t = Translator::new("/w".into(), None, None, None);
        t.own = Some(OwnConfig::default());
        t.initialize();
        let mut out = t.on_value(&json!({"id": 1, "result": {}}));
        for n in 0..3 {
            let start = sent_to(&out, "thread/start")[0]["id"].clone();
            if n == 0 {
                t.start_turn_with("go", &[]);
            }
            let failed = t.on_value(&json!({"id": start, "error": {"message": "not now"}}));
            assert!(matches!(
                events(&failed)[..],
                [
                    HarnessEvent::Unsent,
                    HarnessEvent::TurnCompleted {
                        status: TurnStatus::Failed,
                        ..
                    }
                ]
            ));
            // They may have put their settings right since.
            let read = sent_to(&t.start_turn_with("go", &[]), "config/read")[0]["id"].clone();
            out = t.on_value(
                &json!({"id": read, "result": {"config": {"default_permissions": "mine"}}}),
            );
            assert_eq!(sent_to(&out, "thread/start").len(), 1, "{n}");
        }
        assert_eq!(t.own_profile(), Some("mine"));
        let start = sent_to(&out, "thread/start")[0]["id"].clone();
        let out = t.on_value(&json!({"id": start, "result": {"thread": {"id": "T"}}}));
        assert_eq!(sent_to(&out, "turn/start").len(), 1);

        // The same if Codex said no to our first word.
        let mut t = Translator::new("/w".into(), None, None, None);
        t.own = Some(OwnConfig::default());
        t.initialize();
        t.start_turn_with("go", &[]);
        t.on_value(&json!({"id": 1, "error": {"message": "not now"}}));
        let out = t.start_turn_with("go", &[]);
        let id = sent_to(&out, "initialize")[0]["id"].clone();
        let out = t.on_value(&json!({"id": id, "result": {}}));
        let id = sent_to(&out, "config/read")[0]["id"].clone();
        let out = t.on_value(&json!({"id": id, "result": {"config": {}}}));
        assert_eq!(sent_to(&out, "thread/start").len(), 1);

        // Nor is a conversation given up for a slip in their settings.
        let mode = Some(PermissionMode::Auto);
        let mut t = Translator::new("/w".into(), None, mode, Some("T1".into()));
        t.own = Some(OwnConfig::default());
        t.initialize();
        t.start_turn_with("go", &[]);
        let resume = sent_to(
            &t.on_value(&json!({"id": 1, "result": {}})),
            "thread/resume",
        )[0]["id"]
            .clone();
        let slip = "failed to load configuration: invalid type";
        let out = t.on_value(&json!({"id": resume, "error": {"message": slip}}));
        assert!(!out.iter().any(|out| matches!(out, Out::Send(_))));
        let read = sent_to(&t.start_turn_with("go", &[]), "config/read")[0]["id"].clone();
        let out = t.on_value(&json!({"id": read, "result": {"config": {}}}));
        assert_eq!(
            sent_to(&out, "thread/resume")[0]["params"]["threadId"],
            "T1"
        );
    }

    #[test]
    fn a_name_codex_has_for_the_thread_is_passed_on() {
        let mut t = Translator::new("/w".into(), None, None, None);
        t.thread_id = Some("T1".into());
        let named = |thread: &str, name: Value| {
            json!({"method": "thread/name/updated",
                "params": {"threadId": thread, "threadName": name}})
        };
        let out = t.on_value(&named("T1", json!("Fix the login")));
        assert!(matches!(&events(&out)[..], [HarnessEvent::Title(n)] if n == "Fix the login"));
        assert!(t.on_value(&named("T1", Value::Null)).is_empty());
        assert!(t.on_value(&named("T1", json!(" "))).is_empty());
        // A subagent's name isn't the thread's.
        assert!(t.on_value(&named("T2", json!("Other"))).is_empty());
    }

    #[test]
    fn unsupported_server_requests_are_answered() {
        let mut t = Translator::new("/w".into(), None, None, None);
        let out = t.on_line(r#"{"id":7,"method":"account/chatgptAuthTokens/refresh","params":{}}"#);
        let Out::Send(v) = &out[0] else { panic!() };
        assert_eq!(v["id"], 7);
        assert!(v.get("error").is_some());
    }

    #[test]
    fn multiline_command_execution_uses_one_line_title() {
        let script = "python3 - <<'PY'\nprint(1)\nprint(2)\nPY";
        let body = tool_body(
            &serde_json::json!({
                "type": "commandExecution",
                "id": "cmd-1",
                "command": script,
            }),
            "/w",
        )
        .unwrap();
        let ItemBody::ToolCall { title, input, .. } = body else {
            panic!("{body:?}")
        };
        assert_eq!(title, "python3 - <<'PY' print(1) print(2) PY");
        assert_eq!(input["command"], script);
    }

    #[test]
    fn handoff_injects_items_before_turn_start_and_falls_back_on_method_not_found() {
        let mut t = Translator::new("/w".into(), None, None, None);
        t.own = Some(OwnConfig::default());
        let init = t.initialize();
        let init_id = init["id"].as_u64().unwrap();
        let out = t.on_line(&format!(r#"{{"id":{init_id},"result":{{}}}}"#));
        let start_id = out
            .iter()
            .find_map(|o| match o {
                Out::Send(v) if v.get("method").and_then(Value::as_str) == Some("thread/start") => {
                    v["id"].as_u64()
                }
                _ => None,
            })
            .unwrap();
        t.on_line(&format!(
            r#"{{"id":{start_id},"result":{{"thread":{{"id":"T1"}},"model":"gpt-5.3-codex"}}}}"#
        ));

        let handoff = HandoffContext {
            header: "Cross-harness context handoff.".into(),
            messages: vec![
                loft_harness::HandoffMessage {
                    role: HandoffRole::User,
                    text: "Fix bug".into(),
                },
                loft_harness::HandoffMessage {
                    role: HandoffRole::Assistant,
                    text: "Found it".into(),
                },
            ],
            inline: "Cross-harness context handoff.\n\nFix bug\n\nFound it".into(),
        };

        // 1. Supported server: thread/inject_items succeeds, then clean turn/start.
        let out = t.start_turn_with_handoff(Message::of("Write tests", &[]), Some(handoff.clone()));
        let inject = out
            .iter()
            .find_map(|o| match o {
                Out::Send(v)
                    if v.get("method").and_then(Value::as_str) == Some("thread/inject_items") =>
                {
                    Some(v.clone())
                }
                _ => None,
            })
            .expect("thread/inject_items request");
        assert_eq!(inject["params"]["threadId"], "T1");
        assert_eq!(inject["params"]["items"].as_array().unwrap().len(), 3);
        assert_eq!(
            inject["params"]["items"][2]["content"][0]["type"],
            "output_text"
        );
        let inject_id = inject["id"].as_u64().unwrap();
        let out = t.on_line(&format!(r#"{{"id":{inject_id},"result":{{}}}}"#));
        assert!(out.iter().any(|o| matches!(
            o,
            Out::Event(HarnessEvent::HandoffDelivered { injected: true })
        )));
        let turn_start = out
            .iter()
            .find_map(|o| match o {
                Out::Send(v) if v.get("method").and_then(Value::as_str) == Some("turn/start") => {
                    Some(v.clone())
                }
                _ => None,
            })
            .expect("turn/start after inject");
        assert_eq!(turn_start["params"]["input"][0]["text"], "Write tests");

        // 2. Older server (-32601): falls back to inline prompt text.
        let out = t.start_turn_with_handoff(Message::of("Second try", &[]), Some(handoff.clone()));
        let inject_id = out
            .iter()
            .find_map(|o| match o {
                Out::Send(v)
                    if v.get("method").and_then(Value::as_str) == Some("thread/inject_items") =>
                {
                    v["id"].as_u64()
                }
                _ => None,
            })
            .unwrap();
        let out = t.on_line(&format!(
            r#"{{"id":{inject_id},"error":{{"code":-32601,"message":"method not found"}}}}"#
        ));
        assert!(out.iter().any(|o| matches!(
            o,
            Out::Event(HarnessEvent::HandoffDelivered { injected: false })
        )));
        let turn_start = out
            .iter()
            .find_map(|o| match o {
                Out::Send(v) if v.get("method").and_then(Value::as_str) == Some("turn/start") => {
                    Some(v.clone())
                }
                _ => None,
            })
            .expect("turn/start fallback");
        let sent_text = turn_start["params"]["input"][0]["text"].as_str().unwrap();
        assert!(sent_text.contains("Cross-harness context handoff."));
        assert!(sent_text.ends_with("User message:\nSecond try"));

        // 3. Other error (-32602): fails the turn without sending turn/start.
        let out = t.start_turn_with_handoff(Message::of("Third try", &[]), Some(handoff));
        let inject_id = out
            .iter()
            .find_map(|o| match o {
                Out::Send(v)
                    if v.get("method").and_then(Value::as_str) == Some("thread/inject_items") =>
                {
                    v["id"].as_u64()
                }
                _ => None,
            })
            .unwrap();
        let out = t.on_line(&format!(
            r#"{{"id":{inject_id},"error":{{"code":-32602,"message":"invalid params"}}}}"#
        ));
        assert!(out.iter().all(|o| !matches!(o, Out::Send(_))));
        assert!(out.iter().any(|o| matches!(
            o,
            Out::Event(HarnessEvent::TurnCompleted {
                status: TurnStatus::Failed,
                ..
            })
        )));
    }

    /// It says so and does nothing more: what the message has to bring is for
    /// the core to say.
    #[test]
    fn a_lost_thread_is_said_to_be_lost() {
        let gone = "doesn't have this chat any more";
        for (is_fork, said, why) in [
            (false, "no rollout found for thread id 1-2", gone),
            (true, "no rollout found for thread id 1-2", gone),
            (
                false,
                "disk\nerror",
                "couldn't pick this chat up where it left off (disk error)",
            ),
        ] {
            let id = Some("old-thread".to_owned());
            let mut t = Translator::new("/w".into(), None, None, id.clone().filter(|_| !is_fork));
            t.own = Some(OwnConfig::default());
            t.fork_from = id.filter(|_| is_fork);
            let init = t.initialize();
            let out = t.on_line(&json!({ "id": init["id"], "result": {} }).to_string());
            let how = if is_fork {
                "thread/fork"
            } else {
                "thread/resume"
            };
            let asked = out.iter().find_map(|o| match o {
                Out::Send(v) if v["method"] == how => Some(v["id"].clone()),
                _ => None,
            });
            let _ = t.start_turn("Continue");
            let error = json!({ "code": -32600, "message": said });
            let out = t.on_line(&json!({ "id": asked.unwrap(), "error": error }).to_string());
            assert!(
                matches!(&out[..], [Out::Event(HarnessEvent::LostChat { why: is, .. })] if is == why),
                "{out:?}"
            );
        }
    }
}
