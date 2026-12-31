// Changed for Aere Agents.
//! Pure translation between ACP (Agent Client Protocol v1, JSON-RPC 2.0 over
//! newline-delimited stdio) and canonical harness events. No I/O, so recorded
//! sessions in `fixtures/` replay in tests.
//!
//! Field names follow the stable v1 schema (`agent-client-protocol-schema`
//! 1.15) and were checked against OpenCode 2.2.5's real output. Parsing is
//! tolerant: unknown updates, fields and content blocks are ignored.

mod by_itself;
mod earlier;
mod helpers;
pub use earlier::Replay;

use crate::own_key;
use crate::subagents::SubagentNotice;
use helpers::Helper;
use loft_harness::counts::{self, Counts};
use loft_harness::modes::{Picked, fitting, line, no_more_than, unpicked};
use loft_harness::{Asked, Given, HarnessEvent, McpServer, ToolResult, given, says_nothing};
use loft_protocol::{
    COMMAND_IS_TITLE, ChatCount, ContextUse, DecisionKind, DeltaChannel, HarnessId, ItemBody,
    ItemStatus, ModeInfo, NoticeLevel, PermissionMode, Question, QuestionOption, RequestKind,
    RequestReply, SecretString, Tokens, ToolKind, TurnStatus, Usage,
};
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};

/// ACP protocol version we speak.
pub const PROTOCOL_VERSION: u64 = 1;

#[derive(Debug, Clone)]
pub enum Out {
    Event(HarnessEvent),
    Send(Value),
    /// Reply to a pending `SessionCommand::Query` (e.g. Kiro `/context`).
    QueryReply(Result<Value, String>),
}

/// How much of an agent's own words goes into a line about its mode.
const MAX_SAID: usize = 300;

/// How often an agent that changes its list of modes is put into the picked
/// one with one message.
const MAX_RELISTED: u8 = 5;

/// The agent wants to be signed in first.
const AUTH_REQUIRED: i64 = -32000;

/// Folders beside the chat's own, wherever a session is opened.
const FOLDERS: &str = "additionalDirectories";

#[derive(Debug, Clone, PartialEq, Eq)]
enum Pending {
    Initialize,
    /// The person's own key for it (`own_key.rs`).
    HandOver,
    NewSession,
    /// `session/resume` of the one just begun ([`Translator::begin_session`]).
    GiveFolders(Box<Begun>),
    /// Whatever it says to that, nothing hangs on it.
    Leave,
    LoadSession,
    ResumeSession,
    Prompt,
    /// Kiro's `_kiro/session/compact` extension RPC.
    Compact,
    /// Kiro's `_kiro/session/context` extension RPC.
    ContextQuery,
    /// Kiro's `_session/steer` extension RPC.
    Steer,
    /// ACP's `_session/steering` with this message (`Translator::steering`).
    Steering(String, Vec<(String, String)>),
    /// A model switch can replace the advertised effort options.
    SetModel,
    /// The switch to this mode.
    SetMode {
        to: String,
    },
    Setting,
    /// `session/close` of this helper, or of the conversation itself.
    CloseHelper(String),
    CloseSession,
}

/// A session that gets its folders now.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Begun {
    /// What the agent said to `session/new`.
    said: Value,
    /// What it is asked with, folders and all.
    params: Value,
}

/// A select-style session setting (model or mode) the agent advertised.
#[derive(Debug, Clone, PartialEq)]
enum Setting {
    /// `configOptions[]` entry → `session/set_config_option {configId, value}`.
    ConfigOption {
        id: String,
        current: String,
        values: Vec<String>,
    },
    /// Legacy `modes` → `session/set_mode {modeId}`.
    LegacyMode {
        current: String,
        values: Vec<String>,
    },
    /// Legacy (unstable) `models` → `session/set_model {modelId}`.
    LegacyModel {
        current: String,
        values: Vec<String>,
    },
}

impl Setting {
    fn current(&self) -> &str {
        match self {
            Setting::ConfigOption { current, .. }
            | Setting::LegacyMode { current, .. }
            | Setting::LegacyModel { current, .. } => current,
        }
    }

    fn values(&self) -> &[String] {
        match self {
            Setting::ConfigOption { values, .. }
            | Setting::LegacyMode { values, .. }
            | Setting::LegacyModel { values, .. } => values,
        }
    }

    fn set_current(&mut self, value: &str) {
        match self {
            Setting::ConfigOption { current, .. }
            | Setting::LegacyMode { current, .. }
            | Setting::LegacyModel { current, .. } => *current = value.to_owned(),
        }
    }
}

/// One `tool_call`, merged with every `tool_call_update` seen so far.
#[derive(Debug, Clone, Default)]
struct ToolState {
    /// `ItemStarted` was emitted.
    started: bool,
    /// `ItemCompleted` was emitted.
    done: bool,
    name: Option<String>,
    title: String,
    kind: Option<String>,
    status: Option<String>,
    /// MCP server name from Kiro's `_meta.kiro.serverName` on `tool_call` /
    /// `tool_call_update`. Used for display/normalization when Kiro skips
    /// `session/request_permission` (e.g. Full Access).
    kiro_server: Option<String>,
    raw_input: Value,
    raw_output: Value,
    content: Vec<Value>,
    locations: Vec<Value>,
    /// Output already streamed as `ItemDelta`s.
    streamed: String,
    /// The person said no to it, and the agent hasn't said since that it
    /// runs. It may never say what became of it.
    refused: bool,
    /// The session of the helper whose step it is.
    helper: Option<String>,
}

impl ToolState {
    /// Apply a `ToolCall` / `ToolCallUpdate` object: present fields replace.
    fn merge(&mut self, u: &Value) {
        let s = |k: &str| u.get(k).and_then(Value::as_str).map(str::to_owned);
        if let Some(v) = s("name") {
            self.name = Some(v);
        }
        if let Some(v) = helpers::title(u) {
            self.title = v.to_owned();
        }
        if let Some(v) = s("kind") {
            self.kind = Some(v);
        }
        if let Some(v) = s("status") {
            self.refused &= v != "in_progress";
            self.status = Some(v);
        }
        if let Some(v) = u
            .pointer("/_meta/kiro/serverName")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        {
            self.kiro_server = Some(v.to_owned());
        }
        if let Some(v) = u.get("rawInput").filter(|v| !is_empty(v)) {
            self.raw_input = v.clone();
        }
        if let Some(v) = u.get("rawOutput").filter(|v| !v.is_null()) {
            self.raw_output = v.clone();
        }
        if let Some(v) = u.get("content").and_then(Value::as_array) {
            self.content = v.clone();
        }
        if let Some(v) = u.get("locations").and_then(Value::as_array) {
            self.locations = v.clone();
        }
        if let Some(v) = helpers::of(u) {
            self.helper = Some(v);
        }
    }

    /// Not a word of what the step is.
    fn says_nothing(&self, cwd: &str) -> bool {
        self.title.trim().is_empty()
            && self.name.as_deref().unwrap_or_default().trim().is_empty()
            && match &self.raw_input {
                // The folder it runs in, which the card leaves out.
                Value::Object(input) => input.iter().all(|(key, value)| {
                    let folder = matches!(key.as_str(), "cwd" | "workdir" | "Cwd");
                    says_nothing(value) || folder && value.as_str() == Some(cwd)
                }),
                input => says_nothing(input),
            }
            && self.locations.iter().all(|l| {
                let path = str_at(l, "path");
                path.is_empty() || path == cwd
            })
            && content_words(&self.content).is_empty()
            && diff_text(&self.content, cwd).is_empty()
    }

    fn is_finished(&self) -> bool {
        matches!(self.status.as_deref(), Some("completed" | "failed"))
    }

    /// Still waiting for input or approval; not worth showing yet.
    fn is_pending(&self) -> bool {
        matches!(self.status.as_deref(), None | Some("pending"))
    }
}

#[derive(Debug, Clone)]
struct OpenRequest {
    /// The agent's JSON-RPC id, echoed back verbatim.
    rpc_id: Value,
    kind: OpenRequestKind,
    /// The call it is about.
    step: Option<String>,
    /// The session of the helper that asks; empty: of one that isn't named.
    helper: Option<String>,
}

#[derive(Debug, Clone)]
enum OpenRequestKind {
    /// `session/request_permission`: `(kind, optionId)` pairs, in the agent's order.
    Permission { options: Vec<(String, String)> },
    /// `elicitation/create` (`mode: "form"`): fields to encode back into `content`.
    Elicitation { fields: Vec<ElicitationField> },
}

#[derive(Debug, Clone)]
struct ElicitationField {
    /// Property name in `requestedSchema.properties` (also `Question::id`).
    key: String,
    kind: ElicitationFieldKind,
}

#[derive(Debug, Clone)]
enum ElicitationFieldKind {
    SingleSelect {
        /// `(display_label, const_value)` in option order.
        options: Vec<(String, String)>,
        /// Companion `<key>_other` property name, if paired.
        other_key: Option<String>,
    },
    MultiSelect {
        /// `(display_label, const_value)` in option order.
        options: Vec<(String, String)>,
        /// Companion `<key>_other` property name, if paired.
        other_key: Option<String>,
    },
    Boolean,
    String,
    Integer,
    Number,
}

/// The streamed message or thought currently open.
#[derive(Debug, Clone)]
struct OpenStream {
    native_id: String,
    channel: DeltaChannel,
    message_id: Option<String>,
}

impl OpenStream {
    fn ends(self) -> Out {
        Out::Event(HarnessEvent::ItemCompleted {
            native_id: self.native_id,
            body: None,
            tool_result: None,
            status: ItemStatus::Completed,
        })
    }
}

#[derive(Debug, Default)]
pub struct Translator {
    /// Human name for messages ("OpenCode").
    pub agent: String,
    next_id: u64,
    pending: HashMap<u64, Pending>,
    pub cwd: String,
    pub model: Option<String>,
    pub mode: Option<PermissionMode>,
    /// Reasoning effort wanted (a `thought_level` value); `None` = the
    /// agent's default.
    pub effort: Option<String>,
    resume: Option<String>,
    mcp_servers: Vec<McpServer>,
    /// The session's environment, for what `mcp_servers` need of it.
    pub env: std::sync::Arc<HashMap<String, String>>,
    /// The person's own, for as long as it runs.
    pub(crate) sign_in_key: Option<SecretString>,

    // -- agent capabilities (from `initialize`) --
    load_session: bool,
    resume_session: bool,
    /// `session/close` ends what a session does (`by_itself`).
    can_close: bool,
    /// It works in more folders than one.
    takes_folders: bool,
    /// Antigravity takes words beside its own (`systemPrompt.append`).
    takes_words: bool,
    /// What the person gave the project.
    pub(crate) given: Given,
    /// It isn't told as the session opens: the words and the skills are in
    /// its settings (OpenCode).
    pub(crate) is_given_in_its_settings: bool,
    pub(crate) is_antigravity: bool,
    pub(crate) is_kiro: bool,
    /// `HarnessId` of the agent.
    pub(crate) id: String,
    // -- its modes --
    /// The ones it offers.
    modes: Vec<ModeInfo>,
    /// The picked one, by its own id (`SessionConfig::mode_id`).
    pub(crate) mode_id: Option<String>,
    /// None was picked (`SessionConfig::mode_open`).
    pub(crate) mode_open: bool,
    /// The modes the agent is known to have (`SessionConfig::modes`).
    pub(crate) known_modes: Vec<ModeInfo>,
    /// How often this message's agent was put into the mode again because it
    /// gave another list.
    relisted: u8,
    /// The one its conversation began in by itself.
    pub(crate) own_mode: Option<String>,
    /// It was moved out of that one.
    pub(crate) left_mode: bool,
    /// The conversation began in this session.
    is_new: bool,
    /// Why it gets no messages: it isn't in the mode that was picked.
    mode_blocked: Option<String>,
    /// Whether this session asked for a mode.
    mode_asked: bool,
    /// The agent left the picked mode and was put back, since the last
    /// message.
    put_back: bool,
    /// The agent takes a message into a running turn by
    /// `_session/steering` (`_meta.steering.supported`).
    steering: bool,
    agent_version: Option<String>,
    pub(crate) auth_hint: Option<String>,
    /// The session could not be opened; every turn fails with this.
    fatal: Option<String>,

    // -- session --
    session_id: Option<String>,
    /// What the session that is being begun is asked with once it is there.
    folders_wait: Option<Value>,
    /// One that was begun and not used ([`Translator::begin_with_folders`]).
    left_session: Option<String>,
    /// How the agent can be told that a session isn't needed any more.
    leaves_by: Vec<&'static str>,
    /// `session/load` in flight: its history replay is not re-emitted.
    replaying: bool,
    model_setting: Option<Setting>,
    /// The model it is on until it agrees to those in `models_asked`, the
    /// oldest first. What it was last asked for stands in `model_setting`.
    model_held: String,
    models_asked: VecDeque<String>,
    pub(crate) awaiting_models: bool,
    /// An effort was picked while it had yet to answer about a model.
    effort_waits: bool,
    /// The wait for its models is over, and it hasn't listed any yet.
    models_are_late: bool,
    mode_setting: Option<Setting>,
    /// The `thought_level` option (OpenCode's `effort`). Its values depend
    /// on the model, and switching models resets it.
    effort_setting: Option<Setting>,
    /// Kiro accepts concrete effort levels, including the model's default.
    default_effort: Option<String>,
    /// Setting changes in flight; prompts wait for them.
    settings_in_flight: usize,
    /// What was written into the first of `queued` since.
    queued_more: Vec<String>,
    /// Full access was picked, and the agent has another mode for it.
    full_picked: bool,
    /// Prompts queued until the session exists, with `(mime, base64)` images.
    queued: VecDeque<(String, Vec<(String, String)>)>,
    /// The agent accepts image content blocks (`promptCapabilities.image`).
    images_ok: bool,
    /// Latest Kiro `/context` breakdown translated from `session_info_update`.
    last_kiro_context: Option<Value>,
    /// A `/context` query is waiting for a reply.
    want_context: bool,
    /// A fresh `session_info_update` answered the in-flight `_kiro/session/context`.
    saw_fresh_context: bool,

    // -- turn --
    /// The latest prompt owns completion. Antigravity ends superseded RPCs
    /// as it takes steering messages, before the final assistant reply.
    active_prompt: Option<u64>,
    turn_counts: Option<Counts>,
    interrupted: bool,
    /// The session's cost as the agent last said it (`usage_update.cost`),
    /// and when the turn started: zero in a new session, unknown in a resumed
    /// one until the first update.
    cost_at_start: Option<f64>,
    cost_now: Option<f64>,
    costs_from_zero: bool,
    /// The turn began on a model that OpenCode's Go plan pays for. What it
    /// says such a turn costs is the model's list price.
    is_plan_s: bool,
    /// The whole session's tokens, from an agent that counts them
    /// (`usage_update.cumulativeUsage`).
    whole_tokens: Option<Tokens>,
    stream: Option<OpenStream>,
    seq: u64,
    tools: HashMap<String, ToolState>,
    /// Tool call ids in arrival order, for flushing at turn end.
    tool_order: Vec<String>,
    approvals: Asked<OpenRequest>,
    /// Messages for the running turn the agent didn't take into it: they
    /// are its next prompt.
    unsteered: Vec<(String, Vec<(String, String)>)>,
    /// Calls that were still running as their turn completed (a server left
    /// running, say): they'd end with the agent's process.
    left_running: HashSet<String>,

    // -- background work, and what an agent does by itself --
    /// Non-daemon tool calls still `in_progress` after `end_turn`.
    background_tools: HashMap<String, ToolState>,
    /// Arrival order of `background_tools`.
    background_order: Vec<String>,
    /// Calls that were stopped or refused and are closed already: what is
    /// still said of them is ignored.
    retired_tools: HashSet<String>,
    /// Subagents launched in the current turn (`agy < 1.5.16` returns
    /// `end_turn` before they reply).
    launched_subagents: Vec<String>,
    /// Subagents still running after `end_turn` (`agy < 1.5.16`).
    waiting_subagents: Vec<String>,
    /// LLM steps completed since the last `invoke_subagent` call in this turn.
    steps_since_subagent: usize,
    /// Last `BackgroundTasks` list emitted, to avoid redundant updates.
    last_waiting: Vec<String>,
    /// Unsolicited turn started by the agent with no `session/prompt` open.
    autonomous_turn: bool,
    /// An assistant reply chunk arrived since the last tool/thought in the
    /// autonomous turn.
    autonomous_spoke: bool,
    /// Ready to finish the autonomous turn after a short quiet window.
    autonomous_settle: bool,
    /// How often it said something in such a turn.
    said_by_itself: u64,
    /// The helper whose end is about to have it go on by itself. Until it
    /// does, that helper is waited for.
    woken_by: Option<String>,
    /// The person stopped it, and its helpers have to end first.
    stopping: bool,
    /// The conversation was closed for that, and isn't open again.
    closing: bool,
    /// Counts what a stop has asked for.
    stop_steps: u64,
    /// It didn't stop: its process is to end.
    is_lost: bool,
    /// The agent's helpers, by their sessions.
    helpers: BTreeMap<String, Helper>,
    /// The agent tells when a helper ends.
    tells_of_helpers: bool,
    /// Pending signals for the local Antigravity subagent transcript watcher.
    subagent_notices: Vec<SubagentNotice>,
}

impl Translator {
    pub fn new(
        agent: impl Into<String>,
        cwd: String,
        model: Option<String>,
        mode: Option<PermissionMode>,
        resume: Option<String>,
        mcp_servers: Vec<McpServer>,
    ) -> Self {
        Self {
            agent: agent.into(),
            cwd,
            model,
            mode,
            resume,
            mcp_servers,
            ..Self::default()
        }
    }

    fn request(&mut self, kind: Pending, method: &str, params: Value) -> Value {
        self.next_id += 1;
        self.pending.insert(self.next_id, kind);
        json!({ "jsonrpc": "2.0", "id": self.next_id, "method": method, "params": params })
    }

    fn notify(method: &str, params: Value) -> Value {
        json!({ "jsonrpc": "2.0", "method": method, "params": params })
    }

    fn reply(id: Value, result: Value) -> Value {
        json!({ "jsonrpc": "2.0", "id": id, "result": result })
    }

    fn notice(level: NoticeLevel, text: impl Into<String>) -> Out {
        Out::Event(HarnessEvent::Notice {
            level,
            text: text.into(),
        })
    }

    // -- outgoing -----------------------------------------------------------

    pub fn initialize(&mut self) -> Value {
        let mut params = initialize_params();
        self.ask_of_helpers(&mut params);
        self.request(Pending::Initialize, "initialize", params)
    }

    fn mcp_servers_json(&self) -> Value {
        Value::Array(
            self.mcp_servers
                .iter()
                .map(|s| {
                    let env: Vec<Value> = self
                        .server_env(s)
                        .map(|(name, value)| json!({ "name": name, "value": value }))
                        .collect();
                    json!({ "name": s.name, "command": s.command, "args": s.args, "env": env })
                })
                .collect(),
        )
    }

    fn server_env<'a>(
        &'a self,
        server: &'a McpServer,
    ) -> impl Iterator<Item = (&'a str, &'a str)> + 'a {
        server
            .env
            .iter()
            .filter_map(|name| Some((name.as_str(), self.env.get(name)?.as_str())))
    }

    /// `line` for a log: without what our servers are handed to prove
    /// themselves, and without the person's own key.
    pub fn for_log<'a>(&self, line: &'a str) -> std::borrow::Cow<'a, str> {
        let mut line = std::borrow::Cow::Borrowed(line);
        if let Some(key) = &self.sign_in_key
            && line.contains(key.expose())
        {
            line = line.replace(key.expose(), "[key]").into();
        }
        for server in &self.mcp_servers {
            for (name, value) in self.server_env(server) {
                if !value.is_empty() && line.contains(value) {
                    line = line.replace(value, &format!("[{name}]")).into();
                }
            }
        }
        line
    }

    /// Puts what the person gave the project into what opens the session,
    /// and says what the agent goes without: once in a conversation, as it
    /// begins.
    fn give(&self, params: &mut Value) -> Vec<Out> {
        let given = &self.given;
        let (mut without, mut says) = (Vec::new(), Vec::new());
        if let Some(words) = &given.instructions {
            if self.takes_words {
                params["_meta"]["antigravity"]["systemPrompt"] = json!({ "append": words.text });
            } else if !self.is_given_in_its_settings {
                without.push("instructions");
            }
        }
        let mut folders: Vec<&Path> = Vec::new();
        if !given.folders.is_empty() {
            if self.takes_folders {
                folders.extend(given.folders.iter().map(PathBuf::as_path));
            } else if self.id == HarnessId::OPENCODE {
                // It is let into them by its permissions.
                let odd = given
                    .folders
                    .iter()
                    .filter(|folder| !crate::given::is_plain(folder));
                says.extend(odd.map(|folder| {
                    let folder = loft_harness::modes::line(&folder.to_string_lossy(), 200);
                    format!("OpenCode can’t be given {folder}: there is a * or ? in its name.")
                }));
            } else {
                without.push("folders");
            }
        }
        if let Some(skills) = given
            .skills
            .as_ref()
            .filter(|_| !self.is_given_in_its_settings)
        {
            match self.takes_folders && self.is_antigravity {
                true => folders.push(&skills.root),
                false => without.push("skills"),
            }
        }
        if !folders.is_empty() {
            let cwd_real = loft_config::canonicalize(Path::new(&self.cwd))
                .unwrap_or_else(|_| PathBuf::from(&self.cwd));
            let mut seen = HashSet::new();
            seen.insert(cwd_real);
            let mut unique: Vec<&Path> = Vec::with_capacity(folders.len());
            for folder in folders {
                let real =
                    loft_config::canonicalize(folder).unwrap_or_else(|_| folder.to_path_buf());
                if seen.insert(real) {
                    unique.push(folder);
                }
            }
            if !unique.is_empty() {
                params[FOLDERS] = json!(unique);
            }
        }
        if self.resume.is_some() {
            // All but what is new was said as it began.
            let is_new = given.has_new_folders;
            without.retain(|what| is_new && *what == "folders");
            says.retain(|_| is_new);
        }
        says.extend(given::goes_without(&self.agent, &without));
        // (That is said of a chat that goes on, too: it may be new there.)
        if !given.without.is_empty() && !self.is_given_in_its_settings {
            says.push(given::leaves_none_out(&self.agent));
        }
        says.into_iter()
            .map(|text| Self::notice(NoticeLevel::Warning, text))
            .collect()
    }

    /// There is no chat, and won't be one.
    fn cannot_begin(&mut self, error: String) -> Vec<Out> {
        let had_turn = !self.queued.is_empty();
        self.queued.clear();
        self.fatal = Some(error.clone());
        let mut out = Vec::new();
        if had_turn {
            out.push(Out::Event(HarnessEvent::TurnCompleted {
                status: TurnStatus::Failed,
                usage: None,
                error: Some(error.clone()),
            }));
        } else {
            out.push(Self::notice(NoticeLevel::Warning, error.clone()));
        }
        if self.want_context {
            self.want_context = false;
            out.push(Out::QueryReply(Err(error)));
        }
        out
    }

    fn open_session(&mut self) -> Vec<Out> {
        let mut params = json!({ "cwd": self.cwd, "mcpServers": self.mcp_servers_json() });
        let without = self.give(&mut params);
        let mut out = self.open_session_with(params);
        out.extend(without);
        out
    }

    fn open_session_with(&mut self, mut params: Value) -> Vec<Out> {
        if self.is_kiro && self.mode == Some(PermissionMode::FullAccess) {
            params["_meta"]["kiro"] = json!({ "policyPreset": ["allow-all"] });
        }
        match self.resume.clone() {
            Some(id) if self.load_session => {
                self.replaying = true;
                params["sessionId"] = json!(id);
                vec![Out::Send(self.request(
                    Pending::LoadSession,
                    "session/load",
                    params,
                ))]
            }
            Some(id) if self.resume_session => {
                params["sessionId"] = json!(id);
                vec![Out::Send(self.request(
                    Pending::ResumeSession,
                    "session/resume",
                    params,
                ))]
            }
            Some(_) => vec![Out::Event(HarnessEvent::LostChat {
                why: "can't reopen its earlier chats".into(),
                is_gone: true,
            })],
            None => vec![Out::Send(self.begin_session(params))],
        }
    }

    /// `session/new`, without the folders if they can come after it:
    /// Antigravity 1.6.5 never lets go of one that a session began with, not
    /// in a new process either, whatever a later list says.
    fn begin_session(&mut self, params: Value) -> Value {
        // The copy of the project's skills is ours, and nobody takes it away.
        let skills = self.given.skills.as_ref();
        let ours = skills.map(|skills| json!(skills.root));
        let folders = params.get(FOLDERS).and_then(Value::as_array).cloned();
        let (first, later): (Vec<Value>, Vec<Value>) = folders
            .unwrap_or_default()
            .into_iter()
            .partition(|folder| ours.as_ref() == Some(folder));
        if later.is_empty() || !self.resume_session {
            self.folders_wait = None;
            return self.request(Pending::NewSession, "session/new", params);
        }
        let mut begins = params.clone();
        if let Some(begins) = begins.as_object_mut() {
            begins.remove(FOLDERS);
        }
        if !first.is_empty() {
            begins[FOLDERS] = json!(first);
        }
        self.folders_wait = Some(params);
        self.request(Pending::NewSession, "session/new", begins)
    }

    /// The session just begun doesn't take its folders: one that begins with
    /// them does. Nothing of the first is left, nor heard any more.
    fn begin_with_folders(&mut self, begun: Begun) -> Vec<Out> {
        (self.mode_setting, self.model_setting) = (None, None);
        self.effort_setting = None;
        self.left_session = begun.said["sessionId"].as_str().map(str::to_owned);
        let leaves = json!({ "sessionId": begun.said["sessionId"] });
        let mut out = Vec::new();
        for method in self.leaves_by.clone() {
            out.push(Out::Send(self.request(
                Pending::Leave,
                method,
                leaves.clone(),
            )));
        }
        let new = self.request(Pending::NewSession, "session/new", begun.params);
        out.push(Out::Send(new));
        out
    }

    fn send_prompt(
        &mut self,
        text: &str,
        images: Vec<(String, String)>,
        session: &str,
    ) -> Vec<Out> {
        if self.is_kiro && images.is_empty() && text.trim() == "/compact" {
            let request = self.request(
                Pending::Compact,
                "_kiro/session/compact",
                json!({ "sessionId": session }),
            );
            self.active_prompt = Some(self.next_id);
            return vec![Out::Send(request)];
        }
        let mut out = Vec::new();
        let images = if images.is_empty() || self.images_ok {
            images
        } else {
            out.push(Self::notice(
                NoticeLevel::Warning,
                "This agent doesn't accept images; they weren't sent.",
            ));
            Vec::new()
        };
        let prompt = prompt_blocks(text, &images);
        if self.active_prompt.is_none() {
            self.cost_at_start = self.cost_now;
            self.is_plan_s = self.is_on_go();
        }
        let request = self.request(
            Pending::Prompt,
            "session/prompt",
            json!({ "sessionId": session, "prompt": prompt }),
        );
        self.active_prompt = Some(self.next_id);
        out.push(Out::Send(request));
        out
    }

    fn ready_for_prompts(&self) -> Option<String> {
        (self.settings_in_flight == 0 && !self.awaiting_models && !self.stopping)
            .then(|| self.session_id.clone())
            .flatten()
    }

    fn flush_queue(&mut self) -> Vec<Out> {
        if self.active_prompt.is_some() {
            return vec![];
        }
        let Some(session) = self.ready_for_prompts() else {
            return vec![];
        };
        if let Some(why) = self.mode_blocked.clone() {
            if self.queued.is_empty() {
                return vec![];
            }
            let mut out = self.drop_queued();
            out.push(Out::Event(HarnessEvent::NeedsMode));
            out.extend(self.end_turn(TurnStatus::Failed, Some(why)));
            return out;
        }
        // One prompt at a time; the core never queues more than one.
        self.queued_more.clear();
        match self.queued.pop_front() {
            Some((text, images)) => self.send_prompt(&text, images, &session),
            None => vec![],
        }
    }

    /// The message that waits for its turn is not sent, nor what waits
    /// behind it, which is said for each of those.
    fn drop_queued(&mut self) -> Vec<Out> {
        let others = std::mem::take(&mut self.queued).into_iter().skip(1);
        std::mem::take(&mut self.queued_more)
            .into_iter()
            .chain(others.map(|(text, _)| text))
            .map(|text| Self::notice(NoticeLevel::Warning, format!("Not sent: {text}")))
            .collect()
    }

    pub(crate) fn finish_model_wait(&mut self) -> Vec<Out> {
        self.awaiting_models = false;
        self.models_are_late = true;
        self.session_ready(Vec::new())
    }

    /// What it lists now it hadn't in time: the session went on without the
    /// model that was picked.
    fn late_models(&mut self, models: Vec<loft_protocol::ModelInfo>) -> Vec<Out> {
        self.models_are_late = false;
        let model = self.apply_model(false);
        let mut out = vec![Out::Event(HarnessEvent::SessionReady {
            models,
            native_session_id: String::new(),
            model: self.model_now(),
            slash_commands: vec![],
        })];
        let switching = model.iter().any(|o| matches!(o, Out::Send(_)));
        out.extend(model);
        if !switching {
            out.extend(self.apply_effort(false));
        }
        out
    }

    /// The model it is on, or was last asked for.
    fn model_now(&self) -> Option<String> {
        let now = self.model_setting.as_ref().map(Setting::current);
        now.filter(|m| !m.is_empty()).map(str::to_owned)
    }

    fn session_ready(&mut self, models: Vec<loft_protocol::ModelInfo>) -> Vec<Out> {
        // One that doesn't list its modes again with an earlier conversation.
        let is_picked = self.mode.is_some() && !self.mode_open;
        if self.modes.is_empty() && (is_picked || self.is_left_unsure()) {
            self.modes.clone_from(&self.known_modes);
        }
        // (First, so that it is ready with the model that was picked, not with
        // the agent's own.)
        let model = self.apply_model(self.is_kiro);
        let mut out = vec![Out::Event(HarnessEvent::SessionReady {
            models,
            native_session_id: self.session_id.clone().unwrap_or_default(),
            model: self.model_now(),
            slash_commands: vec![],
        })];
        // A model switch resets effort. Reapply it when the switch is answered.
        let switching = model.iter().any(|o| matches!(o, Out::Send(_)));
        out.extend(model);
        if !self.modes.is_empty() {
            out.push(Out::Event(HarnessEvent::ModesAvailable(self.modes.clone())));
        }
        out.extend(self.learn_own_mode());
        out.extend(self.apply_mode(false));
        if !switching {
            out.extend(self.apply_effort(false));
        }
        if self.want_context {
            if let Some(info) = self.last_kiro_context.clone() {
                self.want_context = false;
                out.push(Out::QueryReply(Ok(info)));
            } else if let Some(session) = self.session_id.clone() {
                self.saw_fresh_context = false;
                out.push(Out::Send(self.request(
                    Pending::ContextQuery,
                    "_kiro/session/context",
                    json!({ "sessionId": session }),
                )));
            }
        }
        out.extend(self.flush_queue());
        out
    }

    /// Ask Kiro for its context breakdown (`_kiro/session/context`).
    pub fn query_context(&mut self) -> Vec<Out> {
        if let Some(err) = &self.fatal {
            return vec![Out::QueryReply(Err(err.clone()))];
        }
        self.want_context = true;
        if let Some(session) = self.session_id.clone() {
            self.saw_fresh_context = false;
            return vec![Out::Send(self.request(
                Pending::ContextQuery,
                "_kiro/session/context",
                json!({ "sessionId": session }),
            ))];
        }
        vec![]
    }

    pub fn start_turn(&mut self, text: &str) -> Vec<Out> {
        self.start_turn_with(text, Vec::new())
    }

    pub(crate) fn startup_failed(&self) -> bool {
        self.fatal.is_some()
    }

    /// `agy` 1.5.14 returned `end_turn` before subagents finished; 1.5.16+
    /// keeps `session/prompt` open until they reply.
    fn antigravity_returns_early_on_subagent(&self) -> bool {
        self.is_antigravity
            && self
                .agent_version
                .as_deref()
                .and_then(parse_semver)
                .is_some_and(|v| v < (1, 5, 16))
    }

    fn background_tasks(&self) -> Vec<String> {
        let mut labels: Vec<String> = self
            .background_order
            .iter()
            .filter_map(|id| self.background_tools.get(id))
            .map(background_tool_label)
            .collect();
        labels.extend(self.waiting_subagents.iter().cloned());
        labels.extend(self.helpers_at_work());
        labels.extend(self.woken_by.clone());
        labels
    }

    fn sync_background_tasks(&mut self) -> Vec<Out> {
        if !self.is_antigravity && !self.tells_of_helpers {
            return vec![];
        }
        if self.helpers_at_work().next().is_some() {
            self.woken_by = None;
        }
        let now = self.background_tasks();
        if now == self.last_waiting {
            return vec![];
        }
        self.last_waiting = now.clone();
        vec![Out::Event(HarnessEvent::BackgroundTasks(now))]
    }

    fn begin_autonomous_turn(&mut self) -> Vec<Out> {
        self.autonomous_turn = true;
        self.autonomous_spoke = false;
        self.autonomous_settle = false;
        self.interrupted = false;
        self.cost_at_start = self.cost_now;
        self.is_plan_s = self.is_on_go();
        self.waiting_subagents.clear();
        self.woken_by = None;
        if self.is_antigravity {
            self.subagent_notices.push(SubagentNotice::TurnStarted);
        }
        let mut out = self.sync_background_tasks();
        out.push(Out::Event(HarnessEvent::TurnStarted));
        out
    }

    pub(crate) fn take_subagent_notices(&mut self) -> Vec<SubagentNotice> {
        std::mem::take(&mut self.subagent_notices)
    }

    /// A prompt with images as `(mime, base64)`.
    pub fn start_turn_with(&mut self, text: &str, images: Vec<(String, String)>) -> Vec<Out> {
        self.put_back = false;
        self.relisted = 0;
        self.interrupted = false;
        self.autonomous_turn = false;
        self.autonomous_spoke = false;
        self.autonomous_settle = false;
        self.waiting_subagents.clear();
        self.woken_by = None;
        if self.is_antigravity {
            self.subagent_notices.push(SubagentNotice::TurnStarted);
        }
        let mut out = self.sync_background_tasks();
        out.push(Out::Event(HarnessEvent::TurnStarted));
        if let Some(error) = self.fatal.clone() {
            out.push(Out::Event(HarnessEvent::TurnCompleted {
                status: TurnStatus::Failed,
                usage: None,
                error: Some(error),
            }));
            return out;
        }
        if self.queued.is_empty() {
            self.queued_more.clear();
        }
        self.queued.push_back((text.to_owned(), images));
        out.extend(self.flush_queue());
        out
    }

    pub(crate) fn steer_with(&mut self, text: &str, images: Vec<(String, String)>) -> Vec<Out> {
        if (self.active_prompt.is_some() || self.autonomous_turn)
            && let Some(session) = self.session_id.clone()
        {
            // After a stop, or not surely in the picked mode, it isn't for
            // this turn.
            if self.interrupted || self.mode_blocked.is_some() || self.switching_mode() {
                return self.not_steered(text.to_owned(), images);
            }
            if self.is_kiro {
                let mut out = Vec::new();
                if text.trim().is_empty() {
                    if !images.is_empty() {
                        out.push(Self::notice(
                            NoticeLevel::Warning,
                            "Kiro doesn't accept images mid-turn; send them when the turn ends.",
                        ));
                    }
                    return out;
                }
                if !images.is_empty() {
                    out.push(Self::notice(
                        NoticeLevel::Warning,
                        "Kiro doesn't accept images mid-turn; only the text was sent.",
                    ));
                }
                let request = self.request(
                    Pending::Steer,
                    "_session/steer",
                    json!({ "sessionId": session, "message": text }),
                );
                out.push(Out::Send(request));
                return out;
            }
            if !self.is_antigravity {
                // Its answer to that may take a while.
                self.said_by_itself += 1;
                self.autonomous_spoke = false;
                return self.steering(text, images, &session);
            }
            self.autonomous_turn = false;
            self.autonomous_spoke = false;
            self.autonomous_settle = false;
            return self.send_prompt(text, images, &session);
        }
        // The first prompt may still be waiting for initialization or a setting.
        let first = self.queued.len() == 1;
        if let Some((prompt, attachments)) = self.queued.back_mut() {
            if first {
                self.queued_more.push(text.to_owned());
            }
            prompt.push_str("\n\n");
            prompt.push_str(text);
            attachments.extend(images);
            return vec![];
        }
        // The reply can arrive as the client sends the steering message.
        self.start_turn_with(text, images)
    }

    /// A message for the running turn, by `_session/steering`. An agent
    /// without it gets the message as its next prompt.
    fn steering(&mut self, text: &str, images: Vec<(String, String)>, session: &str) -> Vec<Out> {
        if !self.steering {
            return self.not_steered(text.to_owned(), images);
        }
        let prompt = prompt_blocks(text, if self.images_ok { &images } else { &[] });
        vec![Out::Send(self.request(
            Pending::Steering(text.to_owned(), images),
            "_session/steering",
            json!({
                "sessionId": session,
                "prompt": prompt,
                // Asked, not started, if no turn runs any more.
                "_meta": { "steering": { "idleBehavior": "promptRequired" } },
            }),
        ))]
    }

    /// The agent didn't take a message into its turn: it is the next prompt,
    /// now if that turn is over.
    fn not_steered(&mut self, text: String, images: Vec<(String, String)>) -> Vec<Out> {
        self.unsteered.push((text, images));
        if self.active_prompt.is_some() {
            return vec![];
        }
        self.send_unsteered()
    }

    fn send_unsteered(&mut self) -> Vec<Out> {
        let mut waiting = std::mem::take(&mut self.unsteered).into_iter();
        let Some((mut text, mut images)) = waiting.next() else {
            return vec![];
        };
        for (more, pictures) in waiting {
            text.push_str("\n\n");
            text.push_str(&more);
            images.extend(pictures);
        }
        self.start_turn_with(&text, images)
    }

    fn stop_answer(&mut self) -> Vec<Out> {
        if self.active_prompt.is_none() {
            if self.autonomous_turn {
                let Some(session) = self.session_id.clone() else {
                    return self.end_turn(TurnStatus::Interrupted, None);
                };
                self.interrupted = true;
                let mut out = vec![Out::Send(Self::notify(
                    "session/cancel",
                    json!({ "sessionId": session }),
                ))];
                out.extend(self.cancel_approvals());
                // No `session/prompt` RPC is in flight to answer `cancelled`.
                out.extend(self.end_turn(TurnStatus::Interrupted, None));
                return out;
            }
            // Not sent yet (session still opening): drop it, and what waits
            // behind it.
            if self.queued.is_empty() {
                return vec![];
            }
            let mut out = self.cancel_approvals();
            out.push(Out::Event(HarnessEvent::Unsent));
            out.push(Out::Event(HarnessEvent::TurnCompleted {
                status: TurnStatus::Interrupted,
                usage: None,
                error: None,
            }));
            out.extend(self.drop_queued());
            return out;
        }
        let Some(session) = self.session_id.clone() else {
            return vec![];
        };
        self.interrupted = true;
        let mut out = vec![Out::Send(Self::notify(
            "session/cancel",
            json!({ "sessionId": session }),
        ))];
        // The client MUST answer pending permission requests with `cancelled`.
        out.extend(self.cancel_approvals());
        out
    }

    /// The answer to a request nobody answers any more.
    fn cancelled(open: OpenRequest) -> Out {
        let result = match open.kind {
            OpenRequestKind::Permission { .. } => json!({ "outcome": { "outcome": "cancelled" } }),
            OpenRequestKind::Elicitation { .. } => json!({ "action": "cancel" }),
        };
        Out::Send(Self::reply(open.rpc_id, result))
    }

    /// The agent wants no answer to its request any more: a helper that asked
    /// was stopped, say.
    fn withdrawn(&mut self, id: &Value) -> Vec<Out> {
        let withdrawn = self.approvals.withdraw(&id_string(id)).into_iter();
        withdrawn
            .flat_map(|(native_id, open)| {
                // It still has to be answered.
                let resolved = Out::Event(HarnessEvent::RequestResolved { native_id });
                [Self::cancelled(open), resolved]
            })
            .collect()
    }

    fn cancel_approvals(&mut self) -> Vec<Out> {
        self.cancel_those(|_| true)
    }

    fn cancel_those(&mut self, which: impl Fn(&OpenRequest) -> bool) -> Vec<Out> {
        let mut out = Vec::new();
        let mut steps = Vec::new();
        for (native_id, mut open) in self.approvals.take_those(which) {
            steps.extend(open.step.take());
            out.push(Self::cancelled(open));
            out.push(Out::Event(HarnessEvent::RequestResolved { native_id }));
        }
        for id in steps {
            out.extend(self.step_refused(&id));
        }
        out
    }

    /// The call `id` is over and closed in the thread, whatever the agent
    /// still says of it.
    fn retire(&mut self, id: &str) {
        if self.retired_tools.len() < MAX_RETIRED {
            self.retired_tools.insert(id.to_owned());
        }
    }

    /// The person said no to the call `id`. It ends with its turn, or here
    /// once that is over: the agent may never say what became of it.
    fn step_refused(&mut self, id: &str) -> Vec<Out> {
        if self.left_running.remove(id) {
            self.retire(id);
            return match self.left_running.is_empty() {
                true => vec![Out::Event(HarnessEvent::Holds(false))],
                false => vec![],
            };
        }
        let Some(tool) = self.tools.get_mut(id).filter(|t| t.started && !t.done) else {
            return vec![];
        };
        tool.refused = true;
        if self.active_prompt.is_some() || self.autonomous_turn {
            return vec![];
        }
        let tool = self.tools.remove(id).unwrap_or_default();
        self.retire(id);
        vec![Out::Event(HarnessEvent::ItemCompleted {
            native_id: id.to_owned(),
            body: Some(self.item_body(&tool)),
            tool_result: None,
            status: ItemStatus::Declined,
        })]
    }

    /// The person said yes to the call `id`. One that was closed before it
    /// asked has no open row to tell that it runs.
    fn step_allowed(&mut self, id: &str) -> Vec<Out> {
        if let Some(tool) = self.tools.get_mut(id) {
            tool.refused = false;
        }
        if self.left_running.len() >= MAX_LEFT_RUNNING || !self.retired_tools.remove(id) {
            return vec![];
        }
        let held = !self.left_running.is_empty();
        self.left_running.insert(id.to_owned());
        match held {
            true => vec![],
            false => vec![Out::Event(HarnessEvent::Holds(true))],
        }
    }

    pub fn set_model(&mut self, model: Option<String>) -> Vec<Out> {
        self.model = model;
        if self.session_id.is_none() || self.awaiting_models {
            return vec![]; // applied once the session exists
        }
        let mut out = self.apply_model(true);
        let has_it = |setting: &Setting| {
            let model = self.model.as_deref();
            model.is_none_or(|model| resolve_model(model, setting.values()).is_some())
        };
        if !self.model_setting.as_ref().is_none_or(has_it) {
            out.extend(self.stays_on_model());
        }
        out
    }

    /// It doesn't take the model that was picked, which is given up with that.
    /// If the person took their pick back meanwhile, there is none to give up.
    fn stays_on_model(&mut self) -> Option<Out> {
        self.model.as_ref()?;
        let now = self.model_now()?;
        let asked = self.model.replace(now.clone());
        Some(Out::Event(HarnessEvent::StaysOnModel { asked, now }))
    }

    pub fn set_effort(&mut self, effort: Option<String>) -> Vec<Out> {
        self.effort = effort;
        if self.session_id.is_none() || self.awaiting_models {
            return vec![];
        }
        if self.pending.values().any(|p| *p == Pending::SetModel) {
            self.effort_waits = true;
            return vec![];
        }
        self.apply_effort(true)
    }

    #[cfg(test)]
    fn set_mode(&mut self, level: Option<PermissionMode>, id: Option<String>) -> Vec<Out> {
        self.set_picked(Picked {
            level,
            id,
            ..Default::default()
        })
    }

    /// The mode that was picked, and the agent's own id for it if it was
    /// picked by that.
    pub fn set_picked(&mut self, picked: Picked) -> Vec<Out> {
        self.left_mode |= self.mode.is_some() || self.mode_open;
        self.mode = picked.level;
        self.mode_id = picked.id;
        self.mode_open = picked.open;
        self.full_picked = false;
        self.put_back = false;
        self.relisted = 0;
        if self.session_id.is_none() || self.awaiting_models {
            return vec![];
        }
        self.apply_mode(true)
    }

    fn setting_request(&mut self, setting: &Setting, value: &str, kind: Pending) -> Value {
        let session = self.session_id.clone().unwrap_or_default();
        self.settings_in_flight += 1;
        match setting {
            Setting::ConfigOption { id, .. } => self.request(
                kind,
                "session/set_config_option",
                json!({ "sessionId": session, "configId": id, "value": value }),
            ),
            Setting::LegacyMode { .. } => self.request(
                kind,
                "session/set_mode",
                json!({ "sessionId": session, "modeId": value }),
            ),
            Setting::LegacyModel { .. } => self.request(
                kind,
                "session/set_model",
                json!({ "sessionId": session, "modelId": value }),
            ),
        }
    }

    /// Ask the agent to switch to `self.model`, if it offers model selection.
    fn apply_model(&mut self, explicit: bool) -> Vec<Out> {
        let Some(wanted) = self.model.clone() else {
            return vec![];
        };
        let Some(mut setting) = self.model_setting.clone() else {
            return if explicit {
                vec![Self::notice(
                    NoticeLevel::Warning,
                    format!("{} doesn't offer model selection over ACP.", self.agent),
                )]
            } else {
                vec![]
            };
        };
        let Some(value) = resolve_model(&wanted, setting.values()) else {
            return vec![Self::notice(
                NoticeLevel::Warning,
                format!("{} doesn't offer the model `{wanted}`.", self.agent),
            )];
        };
        if setting.current() == value {
            return vec![];
        }
        let req = self.setting_request(&setting, &value, Pending::SetModel);
        if self.models_asked.is_empty() {
            self.model_held = setting.current().to_owned();
        }
        self.models_asked.push_back(value.clone());
        setting.set_current(&value);
        self.model_setting = Some(setting);
        vec![Out::Send(req)]
    }

    /// The agent answered the oldest switch to another model. If the last one
    /// asked for was refused, it is on the one before that.
    fn model_answered(&mut self, agrees: bool) -> Vec<Out> {
        let asked = self.models_asked.pop_front();
        if agrees {
            self.model_held = asked.unwrap_or_default();
            return vec![];
        }
        if !self.models_asked.is_empty() {
            return vec![];
        }
        if let Some(setting) = self.model_setting.as_mut() {
            setting.set_current(&self.model_held);
        }
        let mut out: Vec<_> = self.stays_on_model().into_iter().collect();
        // (The effort waited for the answer.)
        let is_picked = std::mem::take(&mut self.effort_waits);
        out.extend(self.apply_effort(is_picked));
        out
    }

    /// Ask the agent for `self.effort` (or, asked explicitly for none, its
    /// `default`), if the current model offers it.
    fn apply_effort(&mut self, explicit: bool) -> Vec<Out> {
        let Some(mut setting) = self.effort_setting.clone() else {
            return if explicit && self.effort.is_some() {
                vec![Self::notice(
                    NoticeLevel::Warning,
                    format!("{} doesn't offer effort levels over ACP.", self.agent),
                )]
            } else {
                vec![]
            };
        };
        let value = match &self.effort {
            Some(e) if setting.values().contains(e) => e.clone(),
            Some(e) => {
                return if explicit {
                    vec![Self::notice(
                        NoticeLevel::Warning,
                        format!("{}'s model doesn't offer the effort `{e}`.", self.agent),
                    )]
                } else {
                    vec![]
                };
            }
            None if explicit && setting.values().iter().any(|v| v == "default") => {
                "default".to_owned()
            }
            None if explicit => match self.default_effort.as_ref() {
                Some(default) if setting.values().contains(default) => default.clone(),
                _ => return vec![],
            },
            None => return vec![],
        };
        if setting.current() == value {
            return vec![];
        }
        let req = self.setting_request(&setting, &value, Pending::Setting);
        setting.set_current(&value);
        self.effort_setting = Some(setting);
        vec![Out::Send(req)]
    }

    /// The mode that was picked.
    fn picked(&self) -> Picked {
        Picked {
            level: self.mode,
            id: self.mode_id.clone(),
            open: self.mode_open,
            unsure: false,
        }
    }

    fn mode_named(&self, id: &str) -> Option<&ModeInfo> {
        self.modes.iter().find(|m| m.id.as_deref() == Some(id))
    }

    /// The mode the agent says it is in.
    fn mode_now(&self) -> Option<&str> {
        let now = self.mode_setting.as_ref().map(Setting::current);
        now.filter(|id| !id.is_empty())
    }

    /// Nobody picked a mode here, but the conversation may have been left in
    /// one, as an earlier chat of the agent's terminal is, and which mode is
    /// the agent's own isn't known: where it is now can be too much.
    fn is_left_unsure(&self) -> bool {
        let own = self.own_mode.as_ref();
        self.mode_open && self.left_mode && own.and_then(|id| self.mode_named(id)).is_none()
    }

    /// Nobody picked a mode, or the freest one: none is too much.
    fn takes_any_mode(&self) -> bool {
        self.mode_open
            || self.full_picked
            || (self.mode == Some(PermissionMode::FullAccess) && self.mode_id.is_none())
    }

    /// A switch was asked for and isn't answered.
    fn switching_mode(&self) -> bool {
        let is = |p: &Pending| matches!(p, Pending::SetMode { .. });
        self.pending.values().any(is)
    }

    /// The mode the agent is to be in, by its own id: `Ok(None)` = the one it
    /// is in. An error if it can't be the one that was picked, and nothing
    /// may run instead.
    fn wanted_mode(&self) -> Result<Option<String>, String> {
        let modes = &self.modes;
        let agent = &self.agent;
        let id_of = |mode: Option<&ModeInfo>| mode.and_then(|m| m.id.clone());
        let own = || id_of(self.own_mode.as_ref().and_then(|id| self.mode_named(id)));
        // Where nothing was kept about its own: the usual one, which asks.
        let usual = || own().or_else(|| id_of(fitting(modes, PermissionMode::AskAll)));
        let nobody_knows = || format!("Nobody knows which mode {agent} has by itself.");
        if self.mode_open {
            let mode = id_of(unpicked(modes)).or_else(own);
            if mode.is_some() || modes.is_empty() || !self.is_left_unsure() {
                return Ok(mode);
            }
            return usual().map(Some).ok_or_else(nobody_knows);
        }
        match (self.mode, &self.mode_id) {
            // Applied by the session's policy preset.
            (Some(PermissionMode::FullAccess), None) if self.is_kiro => Ok(usual()),
            // One that doesn't list them again with an earlier conversation
            // still knows them, or says no.
            (_, Some(id)) if modes.is_empty() || self.mode_named(id).is_some() => {
                Ok(Some(id.clone()))
            }
            (_, Some(id)) => Err(format!(
                "{agent} no longer has the mode “{}”.",
                line(&loft_harness::modes::name(id), MAX_SAID)
            )),
            // Never moved out of it by us: left alone.
            (None, None) if !self.left_mode || modes.is_empty() => Ok(None),
            (None, None) => usual().map(Some).ok_or_else(nobody_knows),
            (Some(level), None) => match fitting(modes, level) {
                // One without a name of its own is how the agent was started.
                Some(mode) => Ok(mode.id.clone().or_else(usual)),
                None if level == PermissionMode::FullAccess => Ok(own()),
                None => Err(format!(
                    "{agent} has no mode for “{}”.",
                    loft_harness::modes::level_name(level)
                )),
            },
        }
    }

    /// Ask the agent to switch to the mode that was picked. While it isn't
    /// surely in that one it gets no messages: not before it answered, nor
    /// when it can't be (`mode_blocked`).
    fn apply_mode(&mut self, say: bool) -> Vec<Out> {
        self.mode_blocked = None;
        if self.switching_mode() {
            return vec![]; // looked at again with the answer
        }
        let wanted = match self.wanted_mode() {
            Ok(wanted) => wanted,
            Err(why) => return self.block_mode(why, say),
        };
        let mut out = Vec::new();
        let full =
            self.mode == Some(PermissionMode::FullAccess) && (self.is_kiro || self.is_antigravity);
        if self.mode_open || (self.mode.is_some() && self.mode_id.is_none() && !full) {
            let mode = wanted.as_deref().or_else(|| self.mode_now());
            let mode = mode.and_then(|id| self.mode_named(id)).cloned();
            out.extend(self.in_mode(mode.as_ref()));
        }
        let Some(to) = wanted.filter(|id| self.mode_now() != Some(id)) else {
            return out;
        };
        self.mode_asked = true;
        let setting = self
            .mode_setting
            .clone()
            .unwrap_or_else(|| Setting::LegacyMode {
                current: String::new(),
                values: Vec::new(),
            });
        let request = self.setting_request(&setting, &to, Pending::SetMode { to: to.clone() });
        out.push(Out::Send(request));
        out
    }

    /// The agent is where it likes to be, and none is too much. Full access
    /// stays that in any mode.
    fn now_in(&mut self) -> Vec<Out> {
        if !self.mode_open && !self.full_picked {
            return vec![];
        }
        let now = self.mode_now().and_then(|id| self.mode_named(id)).cloned();
        self.in_mode(now.as_ref())
    }

    /// The agent works in `mode` in place of the one that was picked.
    fn in_mode(&mut self, mode: Option<&ModeInfo>) -> Vec<Out> {
        let asked = self.picked();
        let now = asked.stands_for(mode);
        if now.same_as(&asked) {
            return vec![];
        }
        self.full_picked = self.takes_any_mode() && !self.mode_open;
        self.mode = now.level;
        self.mode_id = now.id.clone();
        vec![Out::Event(HarnessEvent::InMode { asked, now })]
    }

    /// The agent isn't in the mode that was picked: messages wait for the
    /// person to pick another. Said at once if they just picked it, else with
    /// the message that can't go.
    fn block_mode(&mut self, why: String, say: bool) -> Vec<Out> {
        let text = format!("{why} Pick another mode to go on.");
        self.mode_blocked = Some(text.clone());
        if say {
            vec![Self::notice(NoticeLevel::Warning, text)]
        } else {
            vec![]
        }
    }

    /// The agent answered the request to switch to `to`: `why` not, if it
    /// didn't.
    fn mode_answered(&mut self, to: &str, why: &str) -> Vec<Out> {
        if !matches!(self.wanted_mode(), Ok(Some(id)) if id == to) {
            return self.apply_mode(true); // another was picked since
        }
        let now = self.mode_now().unwrap_or_default().to_owned();
        if now == to {
            return vec![];
        }
        let name = |id: &str| match self.mode_named(id) {
            Some(mode) => mode.name.clone(),
            None if id.is_empty() => "the one it had".into(),
            None => line(&loft_harness::modes::name(id), MAX_SAID),
        };
        let text = format!(
            "{} didn't switch to {} and stays in {}: {}",
            self.agent,
            name(to),
            name(&now),
            line(why, MAX_SAID)
        );
        // It may go on in a mode that allows no more than the picked one.
        let (is, wanted) = (self.mode_named(&now), self.mode_named(to));
        match is.zip(wanted).filter(|(is, to)| no_more_than(is, to)) {
            Some((is, _)) => {
                let is = is.clone();
                let mut out = vec![Self::notice(NoticeLevel::Warning, text)];
                out.extend(self.in_mode(Some(&is)));
                out
            }
            None if self.takes_any_mode() && !self.is_left_unsure() => {
                let is = is.cloned();
                let mut out = vec![Self::notice(NoticeLevel::Warning, text)];
                out.extend(self.in_mode(is.as_ref()));
                out
            }
            None => self.block_mode(text, true),
        }
    }

    /// The mode a new conversation has by itself, once the agent says it.
    fn learn_own_mode(&mut self) -> Vec<Out> {
        if !self.is_new || self.own_mode.is_some() || self.mode_asked {
            return vec![];
        }
        let own = self.mode_now().filter(|id| self.mode_named(id).is_some());
        self.own_mode = own.map(str::to_owned);
        let own = self.own_mode.clone();
        own.map(|id| Out::Event(HarnessEvent::OwnMode(id)))
            .into_iter()
            .collect()
    }

    /// What the agent says of its modes, to tell when it says something else.
    fn mode_state(&self) -> (Option<String>, Vec<ModeInfo>) {
        (self.mode_now().map(str::to_owned), self.modes.clone())
    }

    /// The agent said something of its modes by itself: `before` is what it
    /// said last. One that left the picked mode is put back into it.
    fn mode_moved(&mut self, before: (Option<String>, Vec<ModeInfo>)) -> Vec<Out> {
        if self.session_id.is_none() || self.awaiting_models || self.mode_state() == before {
            return vec![];
        }
        let mut out = Vec::new();
        let listed = self.modes != before.1;
        if listed {
            out.push(Out::Event(HarnessEvent::ModesAvailable(self.modes.clone())));
            out.extend(self.learn_own_mode());
        }
        if self.switching_mode() {
            return out;
        }
        if listed || self.mode_blocked.is_some() {
            let blocked = self.mode_blocked.is_some();
            if self.relisted == MAX_RELISTED {
                if self.takes_any_mode() {
                    out.extend(self.now_in());
                } else if !blocked {
                    let why = format!("{} keeps changing its modes.", self.agent);
                    out.extend(self.block_mode(why, true));
                }
                return out;
            }
            let switch = self.apply_mode(true);
            let asked = switch.iter().any(|o| matches!(o, Out::Send(_)));
            self.relisted += u8::from(asked);
            out.extend(switch);
            return out;
        }
        // Nobody picked it, and it is the agent's own affair.
        if self.takes_any_mode()
            && (!self.mode_open || self.put_back || unpicked(&self.modes).is_none())
        {
            out.extend(self.now_in());
            return out;
        }
        let now = self.mode_now().and_then(|id| self.mode_named(id)).cloned();
        let Ok(Some(wanted)) = self.wanted_mode() else {
            return out;
        };
        let wanted = self.mode_named(&wanted).cloned().unwrap_or_default();
        if let Some(now) = now.filter(|now| *now == wanted || no_more_than(now, &wanted)) {
            if self.mode_open {
                out.extend(self.in_mode(Some(&now)));
            }
            return out;
        }
        if self.put_back {
            let why = format!("{} left the mode “{}”.", self.agent, wanted.name);
            out.extend(self.block_mode(why, true));
            return out;
        }
        self.put_back = true;
        out.push(Self::notice(
            NoticeLevel::Warning,
            format!(
                "{} left the mode “{}” and is put back.",
                self.agent, wanted.name
            ),
        ));
        out.extend(self.apply_mode(true));
        out
    }

    pub fn respond(&mut self, request_id: &str, decision: DecisionKind) -> Vec<Out> {
        self.respond_with(request_id, decision, None)
    }

    pub fn respond_with(
        &mut self,
        request_id: &str,
        decision: DecisionKind,
        reply: Option<&RequestReply>,
    ) -> Vec<Out> {
        let Some(open) = self.approvals.take(request_id) else {
            return vec![];
        };
        let result = match &open.kind {
            OpenRequestKind::Permission { options } => {
                let outcome = match pick_option(options, decision) {
                    Some(option_id) => json!({ "outcome": "selected", "optionId": option_id }),
                    None => json!({ "outcome": "cancelled" }),
                };
                json!({ "outcome": outcome })
            }
            OpenRequestKind::Elicitation { fields } => match decision {
                DecisionKind::AllowOnce | DecisionKind::AllowSession => json!({
                    "action": "accept",
                    "content": encode_elicitation_content(fields, reply),
                }),
                DecisionKind::Deny => json!({ "action": "decline" }),
                DecisionKind::DenyAndStop => json!({ "action": "cancel" }),
            },
        };
        let mut out = vec![
            Out::Send(Self::reply(open.rpc_id, result)),
            Out::Event(HarnessEvent::RequestResolved {
                native_id: request_id.to_owned(),
            }),
        ];
        if let Some(id) = &open.step {
            out.extend(match decision {
                DecisionKind::AllowOnce | DecisionKind::AllowSession => self.step_allowed(id),
                DecisionKind::Deny | DecisionKind::DenyAndStop => self.step_refused(id),
            });
        }
        if decision == DecisionKind::DenyAndStop {
            // PLAN §2.7: reject_once/cancel + session/cancel.
            out.extend(self.interrupt());
        }
        out
    }

    // -- incoming -----------------------------------------------------------

    pub fn on_line(&mut self, line: &str) -> Vec<Out> {
        match serde_json::from_str::<Value>(line) {
            Ok(v) => self.on_value(&v),
            Err(err) => {
                tracing::warn!(%err, "unparseable ACP line");
                vec![]
            }
        }
    }

    pub fn on_value(&mut self, v: &Value) -> Vec<Out> {
        let method = v.get("method").and_then(Value::as_str);
        let params = v.get("params").unwrap_or(&Value::Null);
        match (method, v.get("id")) {
            (Some(m), Some(id)) => self.on_agent_request(m, id.clone(), params),
            (Some("session/update"), None) => self.on_session_update(params),
            (Some("$/cancel_request"), None) => self.withdrawn(&params["requestId"]),
            (Some(helpers::SAYS), None) if self.tells_of_helpers => self.on_helper(params),
            (Some(_), None) => vec![],
            (None, Some(id)) => self.on_response(id, v),
            (None, None) => vec![],
        }
    }

    fn on_response(&mut self, id: &Value, v: &Value) -> Vec<Out> {
        let Some(id) = id.as_u64() else {
            return vec![];
        };
        let Some(kind) = self.pending.remove(&id) else {
            return vec![];
        };
        if kind == Pending::Prompt {
            if let Some(usage) = v.pointer("/result/usage").filter(|u| u.is_object()) {
                self.record_prompt_usage(usage);
            }
            if self.active_prompt != Some(id) {
                return vec![];
            }
        }
        if let Some(err) = v.get("error") {
            return self.on_error(kind, err);
        }
        let mut result = v.get("result").unwrap_or(&Value::Null);
        let (mut whole, mut is_read);
        is_read = false;
        let kind = match kind {
            Pending::NewSession if self.folders_wait.is_some() => {
                let id = result.get("sessionId").and_then(Value::as_str);
                let params = self.folders_wait.take();
                if let (Some(id), Some(params)) = (id, params) {
                    // Now: it may say that one has changed before it answers.
                    self.read_settings(result);
                    let mut gives = params.clone();
                    gives["sessionId"] = json!(id);
                    let begun = Box::new(Begun {
                        said: result.clone(),
                        params,
                    });
                    let (params, gives) = (gives, Pending::GiveFolders(begun));
                    return vec![Out::Send(self.request(gives, "session/resume", params))];
                }
                Pending::NewSession
            }
            // It is still the new one: what it is set to, it may say again.
            Pending::GiveFolders(begun) => {
                if result.get("modes").is_some_and(Value::is_object) {
                    self.mode_setting = None;
                }
                if result.get("models").is_some_and(Value::is_object) {
                    self.model_setting = None;
                }
                self.read_settings(result);
                is_read = true;
                whole = begun.said;
                if let (Some(whole), Some(now)) = (whole.as_object_mut(), result.as_object()) {
                    let now = now
                        .iter()
                        .filter(|(key, value)| *key != "sessionId" && !value.is_null());
                    whole.extend(now.map(|(key, value)| (key.clone(), value.clone())));
                }
                result = &whole;
                Pending::NewSession
            }
            kind => kind,
        };
        match kind {
            // (The first is a new session by now, see above.)
            Pending::GiveFolders(_) | Pending::Leave => vec![],
            Pending::Initialize => {
                let caps = result.get("agentCapabilities").unwrap_or(&Value::Null);
                self.load_session = caps
                    .get("loadSession")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                self.images_ok = caps
                    .pointer("/promptCapabilities/image")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                self.resume_session = caps
                    .pointer("/sessionCapabilities/resume")
                    .is_some_and(|v| !v.is_null());
                self.takes_folders = caps
                    .pointer("/sessionCapabilities/additionalDirectories")
                    .is_some_and(Value::is_object);
                // The first ends what works for it, the second its record.
                self.leaves_by = ["session/close", "session/delete"]
                    .into_iter()
                    .filter(|method| {
                        let can = method.replace("session/", "/sessionCapabilities/");
                        caps.pointer(&can).is_some_and(Value::is_object)
                    })
                    .collect();
                self.hear_of_helpers(caps);
                self.hear_of_closing(caps);
                self.takes_words = self.is_antigravity
                    && caps.pointer("/_meta/antigravity/systemPrompt/append")
                        == Some(&Value::Bool(true));
                self.steering = result
                    .pointer("/_meta/steering/supported")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                if self.auth_hint.is_none() {
                    self.auth_hint = result
                        .pointer("/authMethods/0/description")
                        .or_else(|| result.pointer("/authMethods/0/name"))
                        .and_then(Value::as_str)
                        .map(str::to_owned);
                }
                let name = result
                    .pointer("/agentInfo/name")
                    .and_then(Value::as_str)
                    .unwrap_or(&self.agent);
                let version = result
                    .pointer("/agentInfo/version")
                    .and_then(Value::as_str)
                    .unwrap_or("?");
                self.agent_version = result
                    .pointer("/agentInfo/version")
                    .and_then(Value::as_str)
                    .map(str::to_owned);
                tracing::info!(
                    agent = %name,
                    %version,
                    load_session = self.load_session,
                    resume = self.resume_session,
                    "ACP agent initialized"
                );
                let mut out = Vec::new();
                if !self.load_session && !self.resume_session {
                    out.push(Out::Event(HarnessEvent::CannotResume));
                }
                let Some(key) = self.sign_in_key.clone() else {
                    out.extend(self.open_session());
                    return out;
                };
                // Before any chat, or that has the account it is signed in with.
                match own_key::hands_over(result, &key) {
                    Some(params) => out.push(Out::Send(self.request(
                        Pending::HandOver,
                        "authenticate",
                        params,
                    ))),
                    None => out.extend(self.cannot_begin(own_key::takes_none(&self.agent))),
                }
                out
            }
            Pending::HandOver => self.open_session(),
            Pending::NewSession | Pending::LoadSession | Pending::ResumeSession => {
                self.replaying = false;
                self.closing = false;
                let session = match kind {
                    Pending::NewSession => result
                        .get("sessionId")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_owned(),
                    _ => self.resume.clone().unwrap_or_default(),
                };
                self.session_id = Some(session.clone());
                if self.is_antigravity && !session.is_empty() {
                    self.subagent_notices.push(SubagentNotice::SessionReady {
                        session_id: session,
                        resumed: kind != Pending::NewSession,
                    });
                }
                self.cost_now = None;
                self.costs_from_zero = kind == Pending::NewSession;
                self.whole_tokens = None;
                self.models_are_late = false;
                if !is_read {
                    self.read_settings(result);
                }
                if kind == Pending::NewSession {
                    self.is_new = true;
                    self.left_mode = false;
                    self.own_mode = None;
                }
                if self.is_kiro && self.model_setting.is_none() {
                    self.awaiting_models = true;
                    return vec![];
                }
                let mut out = self.session_ready(offered_models(result));
                let pays = match self.sign_in_key {
                    Some(_) => Some(own_key::pays()),
                    None if self.is_antigravity => crate::pay::antigravity(result),
                    None => None,
                };
                if let Some(pay) = pays {
                    out.push(Out::Event(HarnessEvent::Pays(Some(pay))));
                }
                out
            }
            Pending::Prompt => self.finish_prompt(result),
            Pending::CloseHelper(session) => self.helper_closed(&session),
            Pending::CloseSession => self.open_again(),
            Pending::Compact => {
                let mut out = vec![Self::notice(NoticeLevel::Info, "Compacted conversation.")];
                out.extend(self.end_turn(TurnStatus::Completed, None));
                out
            }
            Pending::ContextQuery => {
                if self.want_context
                    && !self.saw_fresh_context
                    && let Some(info) = self.last_kiro_context.clone()
                {
                    self.want_context = false;
                    return vec![Out::QueryReply(Ok(info))];
                }
                vec![]
            }
            Pending::Steering(text, images) => {
                match result.get("outcome").and_then(Value::as_str) {
                    Some("injected") => vec![],
                    _ => self.not_steered(text, images),
                }
            }
            Pending::Steer => {
                if result.get("queued").and_then(Value::as_bool) == Some(false) {
                    return vec![Self::notice(
                        NoticeLevel::Warning,
                        format!("{} didn't accept the steering message.", self.agent),
                    )];
                }
                vec![]
            }
            Pending::SetModel | Pending::Setting | Pending::SetMode { .. } => {
                self.settings_in_flight = self.settings_in_flight.saturating_sub(1);
                let mut out = Vec::new();
                if kind == Pending::SetModel {
                    out.extend(self.model_answered(true));
                }
                if let Pending::SetMode { to } = &kind {
                    match &mut self.mode_setting {
                        Some(setting) => setting.set_current(to),
                        setting => {
                            *setting = Some(Setting::LegacyMode {
                                current: to.clone(),
                                values: Vec::new(),
                            });
                        }
                    }
                }
                let before = self.mode_state();
                self.read_settings(result);
                if self.models_are_late && self.model_setting.is_some() {
                    out.extend(self.late_models(offered_models(result)));
                }
                match &kind {
                    // It may have answered with the mode it is in instead.
                    Pending::SetMode { to } => {
                        out.extend(self.mode_answered(to, "it answered with that one."));
                    }
                    _ => out.extend(self.mode_moved(before)),
                }
                if !self.pending.values().any(|p| *p == Pending::SetModel) {
                    // It may have answered with the model it is on instead.
                    if kind == Pending::SetModel
                        && self.model_now().is_some_and(|now| now != self.model_held)
                    {
                        out.extend(self.stays_on_model());
                    }
                    // After a model switch the effort is back at the
                    // model's default.
                    let is_picked = std::mem::take(&mut self.effort_waits);
                    if is_picked || result.get("configOptions").is_some() {
                        out.extend(self.apply_effort(is_picked));
                    }
                }
                out.extend(self.flush_queue());
                out
            }
        }
    }

    fn on_error(&mut self, kind: Pending, err: &Value) -> Vec<Out> {
        let msg = err
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or("request failed")
            .to_owned();
        // It is stored in the chat, and may be the first word on whether the
        // key works.
        let msg = match &self.sign_in_key {
            Some(key) if kind != Pending::HandOver => loft_harness::hidden::without_key(msg, key),
            _ => msg,
        };
        let code = err.get("code").and_then(Value::as_i64);
        match kind {
            // Another process may well open it.
            Pending::LoadSession | Pending::ResumeSession if self.closing => self.end_process(),
            // (Signed out, it still has the session.)
            Pending::LoadSession | Pending::ResumeSession if code != Some(AUTH_REQUIRED) => {
                vec![Out::Event(loft_harness::lost_chat(&msg))]
            }
            // Claude Code's adapter for one resumes no session in which nothing
            // was said. Then they come with one that begins with them.
            Pending::GiveFolders(begun) => {
                tracing::warn!(agent = %self.agent, code, "no folders for a new session: {msg}");
                self.begin_with_folders(*begun)
            }
            Pending::Leave => vec![],
            Pending::Initialize
            | Pending::NewSession
            | Pending::LoadSession
            | Pending::ResumeSession => {
                let mut error = format!("{}: {msg}", self.agent);
                let mut out = Vec::new();
                if code == Some(AUTH_REQUIRED) {
                    if let Some(hint) = &self.auth_hint {
                        error.push_str(&format!(" — {hint}"));
                    }
                    out.push(Out::Event(HarnessEvent::SignedOut));
                }
                out.extend(self.cannot_begin(error));
                out
            }
            Pending::HandOver => {
                let key = self.sign_in_key.clone();
                let key = key.unwrap_or_else(|| SecretString::new(""));
                self.cannot_begin(own_key::refused(&self.agent, &msg, &key))
            }
            Pending::Compact => {
                self.end_turn(TurnStatus::Failed, Some(format!("{}: {msg}", self.agent)))
            }
            Pending::ContextQuery => {
                if self.want_context {
                    self.want_context = false;
                    return vec![Out::QueryReply(Err(format!("{}: {msg}", self.agent)))];
                }
                vec![]
            }
            Pending::Steering(text, images) => self.not_steered(text, images),
            Pending::CloseHelper(session) => self.helper_closed(&session),
            Pending::CloseSession => self.open_again(),
            Pending::Steer => vec![Self::notice(
                NoticeLevel::Warning,
                format!("{} couldn't steer the turn: {msg}", self.agent),
            )],
            Pending::Prompt => {
                if !self.interrupted
                    && let Some(previous) = self
                        .pending
                        .iter()
                        .filter(|&(_, kind)| *kind == Pending::Prompt)
                        .map(|(&id, _)| id)
                        .max()
                {
                    self.active_prompt = Some(previous);
                    return vec![Self::notice(
                        NoticeLevel::Warning,
                        format!("{} couldn't steer the turn: {msg}", self.agent),
                    )];
                }
                let (status, error) = if self.interrupted {
                    (TurnStatus::Interrupted, None)
                } else {
                    (TurnStatus::Failed, Some(format!("{}: {msg}", self.agent)))
                };
                let limit = (self.is_antigravity && status == TurnStatus::Failed)
                    .then(|| quota_hit(&msg, now_ms()))
                    .flatten();
                let mut out =
                    Vec::from_iter(limit.map(|l| Out::Event(HarnessEvent::LimitReached(l))));
                out.extend(self.end_turn(status, error));
                out
            }
            Pending::SetMode { to } => {
                self.settings_in_flight = self.settings_in_flight.saturating_sub(1);
                let mut out = self.mode_answered(&to, &msg);
                out.extend(self.flush_queue());
                out
            }
            Pending::SetModel | Pending::Setting => {
                self.settings_in_flight = self.settings_in_flight.saturating_sub(1);
                let mut out = vec![Self::notice(
                    NoticeLevel::Warning,
                    format!("{}: {msg}", self.agent),
                )];
                if kind == Pending::SetModel {
                    out.extend(self.model_answered(false));
                }
                out.extend(self.flush_queue());
                out
            }
        }
    }

    /// Track the agent's model/mode selectors (`configOptions`, or the legacy
    /// `modes` / `models` states).
    fn read_settings(&mut self, result: &Value) {
        if let Some(options) = result.get("configOptions").and_then(Value::as_array) {
            if self.is_kiro {
                // Switching to a model like Auto removes the effort selector.
                self.effort_setting = None;
                self.default_effort = offered_models(result)
                    .into_iter()
                    .find(|m| m.is_default)
                    .and_then(|m| m.default_effort);
            }
            for opt in options {
                let category = opt
                    .get("category")
                    .and_then(Value::as_str)
                    .or_else(|| opt.get("id").and_then(Value::as_str));
                let Some(setting) = config_select(opt) else {
                    continue;
                };
                match category {
                    Some("model") => {
                        self.model_setting = Some(setting);
                        self.keep_asked_model();
                    }
                    Some("mode") => self.mode_setting = Some(setting),
                    Some("thought_level") => self.effort_setting = Some(setting),
                    _ => {}
                }
            }
        }
        let ids = |list: Option<&Value>, key: &str| -> Vec<String> {
            list.and_then(Value::as_array)
                .map(|a| {
                    a.iter()
                        .filter_map(|m| m.get(key).and_then(Value::as_str).map(str::to_owned))
                        .collect()
                })
                .unwrap_or_default()
        };
        if self.mode_setting.is_none()
            && let Some(modes) = result.get("modes").filter(|m| m.is_object())
        {
            self.mode_setting = Some(Setting::LegacyMode {
                current: str_at(modes, "currentModeId"),
                values: ids(modes.get("availableModes"), "id"),
            });
        }
        let modes = offered_modes(result, &self.id);
        if !modes.is_empty() {
            self.modes = modes;
        }
        if self.model_setting.is_none()
            && let Some(models) = result.get("models").filter(|m| m.is_object())
        {
            self.model_setting = Some(Setting::LegacyModel {
                current: str_at(models, "currentModelId"),
                values: ids(models.get("availableModels"), "modelId"),
            });
        }
    }

    /// The agent said which model it is on, while it has yet to answer about
    /// another: that one still counts as picked.
    fn keep_asked_model(&mut self) {
        if let Some(asked) = self.models_asked.back()
            && let Some(setting) = self.model_setting.as_mut()
        {
            self.model_held = setting.current().to_owned();
            setting.set_current(asked);
        }
    }

    fn finish_prompt(&mut self, result: &Value) -> Vec<Out> {
        let stop = result
            .get("stopReason")
            .and_then(Value::as_str)
            .unwrap_or("end_turn");
        let (status, error) = match stop {
            _ if self.interrupted && stop != "end_turn" => (TurnStatus::Interrupted, None),
            "cancelled" => (TurnStatus::Interrupted, None),
            // It ended while its helpers were being stopped.
            _ if self.stopping => (TurnStatus::Interrupted, None),
            "refusal" => (TurnStatus::Failed, Some("The agent declined.".to_owned())),
            "max_tokens" | "max_turn_requests" => (
                TurnStatus::Failed,
                Some(loft_harness::TURN_LIMIT.to_owned()),
            ),
            // end_turn, and anything newer than us.
            _ => (TurnStatus::Completed, None),
        };
        self.end_turn(status, error)
    }

    fn record_prompt_usage(&mut self, usage: &Value) {
        let Some(counts) = Counts::acp(usage) else {
            return;
        };
        match &mut self.turn_counts {
            // A message sent into the turn has an answer of its own.
            Some(all) => all.add(&counts),
            none => *none = Some(counts),
        }
    }

    fn is_on_go(&self) -> bool {
        let model = self.model_setting.as_ref().map(Setting::current);
        self.id == HarnessId::OPENCODE && model.is_some_and(aere_limits::opencode::is_on_go)
    }

    /// What the turn that ends used, and the whole session. `None`: the agent
    /// doesn't say.
    fn turn_used(&mut self) -> Option<Usage> {
        let counts = self.turn_counts.take();
        let at_start = self.cost_at_start.take();
        let at_start = at_start.or(self.costs_from_zero.then_some(0.0));
        let cost = at_start.zip(self.cost_now).map(|(from, to)| to - from);
        let whole = ChatCount {
            tokens: self.whole_tokens.clone(),
            cost_usd: self.cost_now,
            ..ChatCount::default()
        };
        let whole = Some(whole).filter(|w| *w != ChatCount::default());
        if counts.is_none() && whole.is_none() {
            return None;
        }
        Some(Usage {
            cost_usd: cost.filter(|cost| *cost >= 0.0),
            whole: whole.map(Box::new),
            at_rates: std::mem::take(&mut self.is_plan_s) || self.is_on_go(),
            ..counts.unwrap_or_default().usage(vec![])
        })
    }

    fn end_turn(&mut self, status: TurnStatus, error: Option<String>) -> Vec<Out> {
        let usage = self.turn_used();
        let mut out = self.close_stream();
        // Of a helper that nothing more is told of. After a turn that didn't
        // end well a new part begins.
        let goes_on = status == TurnStatus::Completed;
        let silent = self.helpers.values_mut();
        let silent = silent.filter(|helper| !(goes_on && helper.is_open));
        let streams: Vec<_> = silent.filter_map(|helper| helper.stream.take()).collect();
        out.extend(streams.into_iter().map(OpenStream::ends));
        // Whoever still waits hears no, and so does its step. A helper that
        // works on still has its question.
        let at_work: HashSet<String> = std::iter::once(String::new())
            .chain(self.helpers.keys().cloned())
            .filter(|helper| goes_on && self.is_at_work(helper))
            .collect();
        out.extend(self.cancel_those(|open| {
            let helper = open.helper.as_ref();
            helper.is_none_or(|helper| !at_work.contains(helper))
        }));
        let held = !self.left_running.is_empty();
        // Tool calls the agent never ran (still pending) or never finished.
        let item_status = match status {
            TurnStatus::Completed | TurnStatus::Running => ItemStatus::Completed,
            TurnStatus::Interrupted => ItemStatus::Declined,
            TurnStatus::Failed => ItemStatus::Failed,
        };
        let mut go_on = Vec::new();
        for id in std::mem::take(&mut self.tool_order) {
            let Some(mut tool) = self.tools.remove(&id) else {
                continue;
            };
            if tool.done {
                continue;
            }
            let helper = tool.helper.as_ref().map(|id| self.helpers.get(id));
            if helper.flatten().is_some_and(|helper| helper.is_open) {
                // It works on, and says how each step ends.
                go_on.push((id, tool));
                continue;
            }
            self.gets_no_more(&tool);
            if tool.refused || tool.helper.is_some() {
                self.retire(&id);
            } else if status == TurnStatus::Completed
                && tool.started
                && tool.status.as_deref() == Some("in_progress")
            {
                if !self.is_antigravity || is_daemon_tool(&tool) {
                    // Long-running daemons (dev servers, watchers) aren't
                    // blocking work; close the item and remember its id so a
                    // late exit update doesn't create a duplicate row.
                    if self.left_running.len() < MAX_LEFT_RUNNING {
                        self.left_running.insert(id.clone());
                    }
                } else {
                    if !self.background_tools.contains_key(&id) {
                        self.background_order.push(id.clone());
                    }
                    self.background_tools.insert(id, tool);
                    continue;
                }
            }
            if !tool.started {
                out.extend(self.start_tool(&id, &mut tool));
            }
            out.push(Out::Event(HarnessEvent::ItemCompleted {
                native_id: id,
                body: Some(self.item_body(&tool)),
                tool_result: None,
                status: match tool.refused {
                    true => ItemStatus::Declined,
                    false => item_status,
                },
            }));
        }
        self.tools.clear();
        for (id, tool) in go_on {
            self.tool_order.push(id.clone());
            self.tools.insert(id, tool);
        }
        if self.is_antigravity && status == TurnStatus::Interrupted {
            for id in std::mem::take(&mut self.background_order) {
                let Some(tool) = self.background_tools.remove(&id) else {
                    continue;
                };
                self.retire(&id);
                out.push(Out::Event(HarnessEvent::ItemCompleted {
                    native_id: id,
                    body: Some(self.item_body(&tool)),
                    tool_result: None,
                    status: ItemStatus::Declined,
                }));
            }
            self.waiting_subagents.clear();
        }
        if self.antigravity_returns_early_on_subagent()
            && status == TurnStatus::Completed
            && !self.launched_subagents.is_empty()
            && self.steps_since_subagent <= 1
        {
            self.waiting_subagents
                .extend(std::mem::take(&mut self.launched_subagents));
        } else {
            self.launched_subagents.clear();
        }
        self.steps_since_subagent = 0;
        out.extend(self.sync_background_tasks());
        if !held && !self.left_running.is_empty() {
            out.push(Out::Event(HarnessEvent::Holds(true)));
        }
        self.active_prompt = None;
        self.autonomous_turn = false;
        self.autonomous_spoke = false;
        self.autonomous_settle = false;
        self.pending.retain(|_, kind| *kind != Pending::Prompt);
        let stopped = std::mem::take(&mut self.interrupted);
        if self.is_antigravity {
            self.subagent_notices.push(SubagentNotice::TurnEnded {
                waits_for_subagents: !self.antigravity_returns_early_on_subagent()
                    && status == TurnStatus::Completed,
            });
        }
        out.push(Out::Event(HarnessEvent::TurnCompleted {
            status,
            usage,
            error,
        }));
        let mut begun = false;
        if status == TurnStatus::Completed && !stopped {
            begun = !self.unsteered.is_empty();
            out.extend(self.send_unsteered());
        } else {
            // The person stopped it, or it failed: they decide what is next,
            // and an answer about a message sent into it no longer starts
            // anything.
            for (text, _) in std::mem::take(&mut self.unsteered) {
                out.push(Self::notice(
                    NoticeLevel::Warning,
                    format!("Not sent: {text}"),
                ));
            }
            let mut asked: Vec<_> = self
                .pending
                .extract_if(|_, kind| matches!(kind, Pending::Steering(..)))
                .collect();
            asked.sort_by_key(|(id, _)| *id);
            for (_, kind) in asked {
                if let Pending::Steering(text, _) = kind {
                    out.push(Self::notice(
                        NoticeLevel::Warning,
                        format!("The agent may not have read: {text}"),
                    ));
                }
            }
        }
        if stopped {
            // The turn that was to run it is the one the person stopped.
            for (text, _) in std::mem::take(&mut self.queued) {
                out.push(Self::notice(
                    NoticeLevel::Warning,
                    format!("Not sent: {text}"),
                ));
            }
        }
        if !self.queued.is_empty() && !begun {
            // The turn it was sent for ended with this one. It may still
            // wait for a setting.
            out.push(Out::Event(HarnessEvent::TurnStarted));
        }
        out.extend(self.flush_queue());
        out
    }

    /// A tool call as the timeline shows it. Its name comes from what the
    /// agent says about the call, so nothing is decided by it.
    fn item_body(&self, tool: &ToolState) -> ItemBody {
        let servers: Vec<&str> = self.mcp_servers.iter().map(|s| s.name.as_str()).collect();
        let mcp = mcp_tool_name(tool, &servers, self.is_kiro);
        tool_body(tool, &self.cwd, mcp)
    }

    // -- session/update -----------------------------------------------------

    fn on_session_update(&mut self, p: &Value) -> Vec<Out> {
        if let (Some(ours), Some(theirs)) = (
            self.session_id.as_deref(),
            p.get("sessionId").and_then(Value::as_str),
        ) && ours != theirs
        {
            return vec![]; // e.g. a subagent's child session
        }
        if self.left_session.is_some() && self.left_session.as_deref() == p["sessionId"].as_str() {
            return vec![];
        }
        let u = p.get("update").unwrap_or(&Value::Null);
        let update_kind = u.get("sessionUpdate").and_then(Value::as_str);
        if helpers::of(u).is_some()
            && !matches!(
                update_kind,
                Some(
                    "agent_message_chunk"
                        | "agent_thought_chunk"
                        | "tool_call"
                        | "tool_call_update"
                        | "plan"
                )
            )
        {
            return vec![]; // what a helper costs, or is called
        }
        // Slash commands arrive on new and resumed sessions alike (including
        // while `session/load` is replaying history).
        if update_kind == Some("available_commands_update") {
            let mut commands = available_commands(u, self.is_antigravity, self.is_kiro);
            if self.is_given_in_its_settings {
                // (OpenCode leaves a skill out of the chat, and still lists it
                // as a command.)
                let without = &self.given.without.skills;
                commands.retain(|command| !without.contains(&command.name));
            }
            return if commands.is_empty() {
                vec![]
            } else {
                vec![Out::Event(HarnessEvent::CommandsAvailable(commands))]
            };
        }
        // The agent's own name for the conversation (also while its history
        // is replayed, which a rename may have come after).
        let mut out: Vec<Out> = (update_kind == Some("session_info_update"))
            .then(|| u.get("title").and_then(Value::as_str))
            .flatten()
            .filter(|title| !title.trim().is_empty())
            .map(|title| Out::Event(HarnessEvent::Title(title.to_owned())))
            .into_iter()
            .collect();
        if update_kind == Some("session_info_update") && self.is_kiro {
            if let Some((context_use, info)) = kiro_context_info(u) {
                if context_use.tokens > 0 {
                    out.push(Out::Event(HarnessEvent::ContextUsed(context_use)));
                }
                self.last_kiro_context = Some(info.clone());
                if self.want_context {
                    self.want_context = false;
                    self.saw_fresh_context = true;
                    out.push(Out::QueryReply(Ok(info)));
                }
                return out;
            }
            if !self.replaying
                && u.pointer("/_meta/kiro/kind").and_then(Value::as_str)
                    == Some("steering_injected")
            {
                out.extend(self.close_stream());
            }
            return out;
        }
        if !out.is_empty() {
            return out;
        }
        if self.replaying {
            return vec![]; // history the thread already has
        }
        if matches!(update_kind, Some("tool_call" | "tool_call_update"))
            && let Some(id) = u.get("toolCallId").and_then(Value::as_str)
            && self.left_running.contains(id)
        {
            // A call by the same id is another one.
            let again = update_kind == Some("tool_call");
            if again || matches!(str_at(u, "status").as_str(), "completed" | "failed") {
                self.left_running.remove(id);
                if self.left_running.is_empty() {
                    out.push(Out::Event(HarnessEvent::Holds(false)));
                }
            }
            if !again {
                return out;
            }
        }
        if matches!(update_kind, Some("tool_call" | "tool_call_update"))
            && let Some(id) = u.get("toolCallId").and_then(Value::as_str)
        {
            if self.retired_tools.contains(id) {
                let over = matches!(str_at(u, "status").as_str(), "completed" | "failed");
                let again = !self.is_antigravity && update_kind == Some("tool_call");
                if over || again {
                    self.retired_tools.remove(id);
                }
                if !again {
                    return vec![];
                }
            }
            if self.background_tools.contains_key(id) {
                return self.background_tool_update(id, u);
            }
        }
        if self.wakes(u, update_kind) {
            if self.stopping {
                return out; // the first helper that ended woke it
            }
            out.extend(self.begin_autonomous_turn());
        }
        // (Whether it is a helper that says it, the turn is none of its.)
        let is_its_turn = self.autonomous_turn && helpers::of(u).is_none();
        self.said_by_itself += u64::from(is_its_turn);
        match update_kind {
            Some("agent_message_chunk") => {
                let text = content_text(u.get("content").unwrap_or(&Value::Null));
                if !text.is_empty() && is_its_turn {
                    self.autonomous_spoke = true;
                    self.autonomous_settle = false;
                }
                out.extend(self.chunk(u, DeltaChannel::Text));
            }
            Some("agent_thought_chunk") => {
                let text = content_text(u.get("content").unwrap_or(&Value::Null));
                if !text.is_empty() && is_its_turn {
                    self.autonomous_spoke = false;
                    self.autonomous_settle = false;
                }
                out.extend(self.chunk(u, DeltaChannel::Reasoning));
            }
            Some("tool_call") | Some("tool_call_update") => {
                if is_its_turn {
                    self.autonomous_spoke = false;
                    self.autonomous_settle = false;
                }
                out.extend(self.tool_update(u));
            }
            Some("plan") => {
                if is_its_turn {
                    self.autonomous_settle = false;
                }
                out.extend(self.plan(u));
            }
            Some("current_mode_update") => {
                let before = self.mode_state();
                if !self.switching_mode()
                    && let Some(id) = u
                        .get("currentModeId")
                        .or_else(|| u.get("modeId"))
                        .and_then(Value::as_str)
                    && let Some(setting) = self.mode_setting.as_mut()
                    && setting.current() != id
                    && (setting.values().is_empty() || setting.values().iter().any(|v| v == id))
                {
                    setting.set_current(id);
                }
                out.extend(self.mode_moved(before));
            }
            Some("config_option_update") => {
                let before = self.mode_state();
                self.read_settings(u);
                if self.awaiting_models && self.model_setting.is_some() {
                    self.awaiting_models = false;
                    out.extend(self.session_ready(offered_models(u)));
                } else if self.models_are_late && self.model_setting.is_some() {
                    out.extend(self.late_models(offered_models(u)));
                    out.extend(self.mode_moved(before));
                } else {
                    out.extend(self.mode_moved(before));
                }
            }
            Some("usage_update") => {
                if u.pointer("/cost/currency").and_then(Value::as_str) == Some("USD") {
                    self.cost_now = counts::dollars(u.pointer("/cost/amount"));
                }
                // (It is told of what changed: left out, it still counts.)
                if let Some(whole) = u.get("cumulativeUsage") {
                    let models = counts::acp_models(&whole["models"]);
                    self.whole_tokens = Counts::acp(whole).and_then(|c| c.tokens(models));
                }
                if self.is_antigravity {
                    // Antigravity emits `usage_update` once at the end of an
                    // LLM response. Closing the open reply message lets the UI
                    // show "Working…" while waiting on background work before
                    // the next step arrives.
                    if self
                        .stream
                        .as_ref()
                        .is_some_and(|s| s.channel == DeltaChannel::Text)
                    {
                        out.extend(self.close_stream());
                    }
                    let used = u.get("used").and_then(Value::as_u64).unwrap_or(0);
                    if used > 0 && !self.launched_subagents.is_empty() {
                        self.steps_since_subagent += 1;
                    }
                    if self.autonomous_turn
                        && self.active_prompt.is_none()
                        && self.autonomous_spoke
                        && self.approvals.is_empty()
                    {
                        self.autonomous_settle = true;
                    }
                }
                if let Some(tokens) = u.get("used").and_then(Value::as_u64).filter(|t| *t > 0) {
                    out.push(Out::Event(HarnessEvent::ContextUsed(ContextUse {
                        tokens,
                        window: u.get("size").and_then(Value::as_u64),
                    })));
                }
            }
            Some("notice") => {
                let level = match u.get("severity").and_then(Value::as_str) {
                    Some("info") => NoticeLevel::Info,
                    _ => NoticeLevel::Warning,
                };
                let title = str_at(u, "title");
                let text = match u.get("description").and_then(Value::as_str) {
                    Some(d) if !d.is_empty() => format!("{title}: {d}"),
                    _ => title,
                };
                out.push(Self::notice(level, text));
            }
            // user_message_chunk (replay only), session_info_update,
            // compaction…: nothing to show.
            _ => {}
        }
        out
    }

    fn close_stream(&mut self) -> Vec<Out> {
        self.close_stream_of(None)
    }

    /// The agent's own, or that of one of its helpers.
    fn close_stream_of(&mut self, helper: Option<&str>) -> Vec<Out> {
        let stream = self.stream_of(helper).and_then(Option::take);
        stream.into_iter().map(OpenStream::ends).collect()
    }

    fn stream_of(&mut self, helper: Option<&str>) -> Option<&mut Option<OpenStream>> {
        match helper {
            None => Some(&mut self.stream),
            Some(id) => self.helpers.get_mut(id).map(|helper| &mut helper.stream),
        }
    }

    fn chunk(&mut self, u: &Value, channel: DeltaChannel) -> Vec<Out> {
        let text = content_text(u.get("content").unwrap_or(&Value::Null));
        if text.is_empty() {
            return vec![];
        }
        let helper = helpers::of(u);
        let parent = helper.as_ref().and_then(|id| self.step_of(id));
        if helper.is_some() && parent.is_none() {
            return vec![]; // nowhere to stand but in the agent's own answer
        }
        let message_id = u
            .get("messageId")
            .and_then(Value::as_str)
            .map(str::to_owned);
        let mut out = Vec::new();
        let open = self.stream_of(helper.as_deref()).and_then(|s| s.clone());
        let mut open = open.filter(|s| {
            s.channel == channel && (message_id.is_none() || s.message_id == message_id)
        });
        if open.is_none() {
            out.extend(self.close_stream_of(helper.as_deref()));
            self.seq += 1;
            let (prefix, body) = match channel {
                DeltaChannel::Reasoning => (
                    "thought",
                    ItemBody::Reasoning {
                        text: String::new(),
                    },
                ),
                _ => (
                    "msg",
                    ItemBody::AssistantMessage {
                        text: String::new(),
                    },
                ),
            };
            let native_id = format!("acp:{prefix}:{}", self.seq);
            out.push(Out::Event(HarnessEvent::ItemStarted {
                native_id: native_id.clone(),
                body,
                parent,
            }));
            open = Some(OpenStream {
                native_id,
                channel,
                message_id,
            });
            if let Some(stream) = self.stream_of(helper.as_deref()) {
                stream.clone_from(&open);
            }
        }
        if let Some(s) = open {
            out.push(Out::Event(HarnessEvent::ItemDelta {
                native_id: s.native_id,
                channel,
                text,
            }));
        }
        out
    }

    fn start_tool(&mut self, id: &str, tool: &mut ToolState) -> Vec<Out> {
        let mut out = self.close_stream_of(tool.helper.as_deref());
        tool.started = true;
        out.push(Out::Event(HarnessEvent::ItemStarted {
            native_id: id.to_owned(),
            body: self.item_body(tool),
            parent: tool.helper.as_ref().and_then(|id| self.step_of(id)),
        }));
        out
    }

    fn tool_update(&mut self, u: &Value) -> Vec<Out> {
        let Some(id) = u
            .get("toolCallId")
            .and_then(Value::as_str)
            .map(str::to_owned)
        else {
            return vec![];
        };
        let mut tool = match self.tools.remove(&id) {
            Some(t) => t,
            None => {
                self.tool_order.push(id.clone());
                ToolState::default()
            }
        };
        tool.merge(u);
        let mut out = Vec::new();
        if tool.done {
            self.tools.insert(id, tool);
            return out;
        }
        // Agents announce calls as `pending` before their input is known;
        // show them once they run (or ask for approval).
        if !tool.started && (!tool.is_pending() || tool.is_finished()) {
            out.extend(self.start_tool(&id, &mut tool));
            self.may_go_on(&tool);
            if self.is_antigravity && tool.name.as_deref() == Some("invoke_subagent") {
                let role = tool
                    .raw_input
                    .get("Role")
                    .or_else(|| tool.raw_input.get("role"))
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned();
                let prompt = tool
                    .raw_input
                    .get("Prompt")
                    .or_else(|| tool.raw_input.get("prompt"))
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned();
                self.subagent_notices.push(SubagentNotice::Launched {
                    tool_call_id: id.clone(),
                    role,
                    prompt,
                });
            }
        }
        if tool.started && !tool.is_finished() {
            // Stream growing text output (content replaces on each update).
            let text = tool_output(&tool, &self.cwd);
            if let Some(suffix) = text.strip_prefix(tool.streamed.as_str())
                && !suffix.is_empty()
            {
                out.push(Out::Event(HarnessEvent::ItemDelta {
                    native_id: id.clone(),
                    channel: DeltaChannel::Output,
                    text: suffix.to_owned(),
                }));
                tool.streamed = text;
            }
        }
        if tool.started && tool.is_finished() {
            tool.done = true;
            let failed = tool.status.as_deref() == Some("failed");
            if self.antigravity_returns_early_on_subagent() && !failed {
                match tool.name.as_deref() {
                    Some("invoke_subagent") => {
                        self.launched_subagents.push(subagent_label(&tool));
                        self.steps_since_subagent = 0;
                    }
                    Some("manage_subagents")
                        if matches!(
                            tool.raw_input.get("Action").and_then(Value::as_str),
                            Some("kill" | "kill_all")
                        ) =>
                    {
                        self.launched_subagents.clear();
                    }
                    _ => {}
                }
            }
            if self.is_antigravity {
                match tool.name.as_deref() {
                    Some("invoke_subagent") if !failed => {
                        // Antigravity's `invoke_subagent` returns immediately
                        // while the subagent runs in the background; keep the
                        // item open with a launch receipt until its transcript
                        // finishes (or `manage_subagents` kills it).
                        out.push(Out::Event(HarnessEvent::ToolOutput {
                            native_id: id.clone(),
                            result: ToolResult {
                                output: helpers::RECEIPT.to_owned(),
                                is_error: false,
                                images: Vec::new(),
                            },
                        }));
                        self.tools.insert(id, tool);
                        return out;
                    }
                    Some("invoke_subagent") => {
                        self.subagent_notices.push(SubagentNotice::LaunchFailed {
                            tool_call_id: id.clone(),
                        });
                    }
                    Some("send_message") if !failed => {
                        if let Some(recipient) = tool
                            .raw_input
                            .get("Recipient")
                            .or_else(|| tool.raw_input.get("recipient"))
                            .and_then(Value::as_str)
                            .filter(|s| !s.is_empty())
                        {
                            self.subagent_notices.push(SubagentNotice::SentMessage {
                                recipient: recipient.to_owned(),
                            });
                        }
                    }
                    Some("manage_subagents") if !failed => {
                        match tool.raw_input.get("Action").and_then(Value::as_str) {
                            Some("kill_all") => {
                                self.subagent_notices.push(SubagentNotice::Killed {
                                    conversation_ids: None,
                                });
                            }
                            Some("kill") => {
                                let ids = tool
                                    .raw_input
                                    .get("ConversationIds")
                                    .and_then(Value::as_array)
                                    .map(|a| {
                                        a.iter()
                                            .filter_map(Value::as_str)
                                            .map(str::to_owned)
                                            .collect::<Vec<_>>()
                                    })
                                    .unwrap_or_default();
                                if !ids.is_empty() {
                                    self.subagent_notices.push(SubagentNotice::Killed {
                                        conversation_ids: Some(ids),
                                    });
                                }
                            }
                            _ => {}
                        }
                    }
                    _ => {}
                }
            }
            if let Some(session) = helpers::begun_by(&tool).filter(|_| !failed) {
                out.extend(self.helper_begins(&id, &tool, session));
                self.tools.insert(id, tool);
                return out;
            }
            self.gets_no_more(&tool);
            out.push(Out::Event(HarnessEvent::ItemCompleted {
                native_id: id.clone(),
                body: Some(self.item_body(&tool)),
                tool_result: Some(ToolResult {
                    output: tool_output(&tool, &self.cwd),
                    is_error: failed,
                    images: tool_images(&tool),
                }),
                status: if failed {
                    ItemStatus::Failed
                } else {
                    ItemStatus::Completed
                },
            }));
        }
        self.tools.insert(id, tool);
        out
    }

    /// Update a tool call that stayed running in the background past `end_turn`.
    fn background_tool_update(&mut self, id: &str, u: &Value) -> Vec<Out> {
        let Some(mut tool) = self.background_tools.remove(id) else {
            return vec![];
        };
        tool.merge(u);
        let mut out = Vec::new();
        if !tool.is_finished() {
            let text = tool_output(&tool, &self.cwd);
            if let Some(suffix) = text.strip_prefix(tool.streamed.as_str())
                && !suffix.is_empty()
            {
                out.push(Out::Event(HarnessEvent::ItemDelta {
                    native_id: id.to_owned(),
                    channel: DeltaChannel::Output,
                    text: suffix.to_owned(),
                }));
                tool.streamed = text;
            }
            self.background_tools.insert(id.to_owned(), tool);
            return out;
        }
        let failed = tool.status.as_deref() == Some("failed");
        self.background_order.retain(|existing| existing != id);
        out.push(Out::Event(HarnessEvent::ItemCompleted {
            native_id: id.to_owned(),
            body: Some(self.item_body(&tool)),
            tool_result: Some(ToolResult {
                output: tool_output(&tool, &self.cwd),
                is_error: failed,
                images: tool_images(&tool),
            }),
            status: if failed {
                ItemStatus::Failed
            } else {
                ItemStatus::Completed
            },
        }));
        out.extend(self.sync_background_tasks());
        out
    }

    fn plan(&mut self, u: &Value) -> Vec<Out> {
        let entries = u
            .get("entries")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let todos: Vec<Value> = entries
            .iter()
            .map(|e| {
                json!({
                    "content": str_at(e, "content"),
                    "status": e.get("status").and_then(Value::as_str).unwrap_or("pending"),
                    "priority": e.get("priority").and_then(Value::as_str).unwrap_or("medium"),
                })
            })
            .collect();
        let done = todos.iter().filter(|t| t["status"] == "completed").count();
        let checklist = todos
            .iter()
            .map(|t| {
                let mark = match t["status"].as_str() {
                    Some("completed") => "[x]",
                    Some("in_progress") => "[~]",
                    _ => "[ ]",
                };
                format!("{mark} {}", t["content"].as_str().unwrap_or_default())
            })
            .collect::<Vec<_>>()
            .join("\n");
        let helper = helpers::of(u);
        let parent = helper.as_ref().and_then(|id| self.step_of(id));
        if helper.is_some() && parent.is_none() {
            return vec![];
        }
        let mut out = self.close_stream_of(helper.as_deref());
        self.seq += 1;
        let native_id = format!("acp:plan:{}", self.seq);
        out.push(Out::Event(HarnessEvent::ItemStarted {
            native_id: native_id.clone(),
            body: ItemBody::ToolCall {
                tool: "Plan".into(),
                tool_kind: ToolKind::Todo,
                title: format!("{done}/{} done", todos.len()),
                input: json!({ "todos": todos }),
                output: None,
                is_error: false,
                images: Vec::new(),
            },
            parent,
        }));
        out.push(Out::Event(HarnessEvent::ItemCompleted {
            native_id,
            body: None,
            tool_result: Some(ToolResult {
                output: checklist,
                is_error: false,
                images: Vec::new(),
            }),
            status: ItemStatus::Completed,
        }));
        out
    }

    // -- agent → client requests --------------------------------------------

    fn on_agent_request(&mut self, method: &str, id: Value, p: &Value) -> Vec<Out> {
        match method {
            "session/request_permission"
                if self.is_stopped(helpers::of(&p["toolCall"]).as_deref()) =>
            {
                let result = json!({ "outcome": { "outcome": "cancelled" } });
                vec![Out::Send(Self::reply(id, result))]
            }
            "elicitation/create" if self.is_stopped(None) => {
                vec![Out::Send(Self::reply(id, json!({ "action": "cancel" })))]
            }
            "session/request_permission" => self.permission(id, p),
            "elicitation/create" => self.elicitation(id, p),
            _ => {
                // fs/* and terminal/* are not advertised; anything else is
                // newer than us. Answer so the agent never blocks.
                vec![Out::Send(json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "error": { "code": -32601, "message": format!("Agentloft does not handle {method}") },
                }))]
            }
        }
    }

    /// Keep a request until the person answers it: its name for the core, or
    /// the refusals when the agent uses the id of one that is still open.
    fn open_request(
        &mut self,
        rpc_id: Value,
        kind: OpenRequestKind,
        step: Option<String>,
        helper: Option<String>,
    ) -> Result<String, Vec<Out>> {
        let id = id_string(&rpc_id);
        let new = OpenRequest {
            rpc_id,
            kind,
            step,
            helper,
        };
        self.approvals.add(&id, new).map_err(|refused| {
            let mut out = Vec::new();
            let mut steps = vec![refused.new.step.clone()];
            if let Some((native_id, open)) = refused.open {
                steps.push(open.step.clone());
                out.push(Self::cancelled(open));
                out.push(Out::Event(HarnessEvent::RequestResolved { native_id }));
            }
            out.push(Self::cancelled(refused.new));
            for id in steps.into_iter().flatten() {
                out.extend(self.step_refused(&id));
            }
            out
        })
    }

    fn elicitation(&mut self, rpc_id: Value, p: &Value) -> Vec<Out> {
        if p.get("mode").and_then(Value::as_str) != Some("form") {
            return vec![Out::Send(json!({
                "jsonrpc": "2.0",
                "id": rpc_id,
                "error": { "code": -32602, "message": "Agentloft only supports form elicitation" },
            }))];
        }
        let (questions, fields) = match parse_elicitation_form(p) {
            Ok(parsed) => parsed,
            Err(msg) => {
                return vec![Out::Send(json!({
                    "jsonrpc": "2.0",
                    "id": rpc_id,
                    "error": { "code": -32602, "message": msg },
                }))];
            }
        };
        let mut out = Vec::new();
        if self.is_antigravity {
            if self.active_prompt.is_none() && !self.autonomous_turn {
                out.extend(self.begin_autonomous_turn());
            }
            self.autonomous_settle = false;
        }
        let tool_id = p
            .get("toolCallId")
            .and_then(Value::as_str)
            .map(str::to_owned);
        // (OpenCode doesn't say which of its helpers asks, only leaves the
        // step out. The answer goes on meanwhile.)
        let helper = match &tool_id {
            Some(id) => self.tools.get(id).and_then(|tool| tool.helper.clone()),
            None => (!self.helpers.is_empty()).then(String::new),
        };
        if helper.is_none() {
            out.extend(self.close_stream());
        }
        if let Some(id) = &tool_id
            && let Some(mut tool) = self.tools.remove(id)
        {
            if !tool.started {
                out.extend(self.start_tool(id, &mut tool));
            }
            self.tools.insert(id.clone(), tool);
        }
        let first = questions
            .first()
            .map(|q| q.question.as_str())
            .unwrap_or_default();
        let title = if first.is_empty() {
            format!("{} has a question", self.agent)
        } else {
            format!("{}: {}", self.agent, one_line(first, 200))
        };
        let kind = OpenRequestKind::Elicitation { fields };
        let native_id = match self.open_request(rpc_id, kind, None, helper) {
            Ok(id) => id,
            Err(refused) => {
                out.extend(refused);
                return out;
            }
        };
        out.push(Out::Event(HarnessEvent::RequestOpened {
            native_id,
            kind: RequestKind::Question,
            title,
            detail: json!({ "questions": questions }),
            options: vec![
                DecisionKind::AllowOnce,
                DecisionKind::Deny,
                DecisionKind::DenyAndStop,
            ],
            related_item: tool_id,
        }));
        out
    }

    /// The agent asks before a step. The person answers every one of them.
    fn permission(&mut self, rpc_id: Value, p: &Value) -> Vec<Out> {
        let options: Vec<(String, String)> = p
            .get("options")
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(|o| {
                        Some((
                            o.get("kind")?.as_str()?.to_owned(),
                            o.get("optionId")?.as_str()?.to_owned(),
                        ))
                    })
                    .collect()
            })
            .unwrap_or_default();
        // What the lasting yes we'd send is called.
        let covers = pick_option(&options, DecisionKind::AllowSession).and_then(|id| {
            let options = p.get("options")?.as_array()?;
            let named = |o: &&Value| o.get("optionId").and_then(Value::as_str) == Some(&id);
            let name = options.iter().find(named)?.get("name")?.as_str()?;
            let plain = ["always allow", "allow always", "always"];
            let says_more = !plain.contains(&name.trim().to_lowercase().as_str());
            says_more.then(|| format!("what the agent calls “{name}”"))
        });
        let call = p.get("toolCall").unwrap_or(&Value::Null);
        let tool_id = call
            .get("toolCallId")
            .and_then(Value::as_str)
            .map(str::to_owned);

        let mut out = Vec::new();
        if self.is_antigravity {
            if self.active_prompt.is_none() && !self.autonomous_turn {
                out.extend(self.begin_autonomous_turn());
            }
            self.autonomous_settle = false;
        }
        // A step that went on after its turn has its place already.
        let background = tool_id
            .as_ref()
            .and_then(|id| self.background_tools.get(id))
            .cloned();
        let has_place = background.is_some()
            || tool_id.as_ref().is_some_and(|id| {
                self.retired_tools.contains(id) || self.left_running.contains(id)
            });
        let mut tool = background
            .or_else(|| self.tools.remove(tool_id.as_ref()?))
            .unwrap_or_default();
        let status = tool.status.clone();
        tool.merge(call);
        if !tool.started {
            // Asking for approval: show the call now.
            tool.status = Some("pending".into());
        } else {
            tool.status = status;
        }
        if let Some(id) = &tool_id
            && !has_place
            && !self.tool_order.contains(id)
        {
            self.tool_order.push(id.clone());
        }
        // Kiro says which server and tool it is about, apart from the title.
        let mcp = p
            .pointer("/_meta/kiro/mcpTool")
            .filter(|m| self.is_kiro && m.get("version").and_then(Value::as_u64) == Some(1))
            .and_then(|m| {
                let of = |key: &str| {
                    m.pointer(key)
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                };
                let (server, name) = (of("/identity/serverName")?, of("/identity/toolName")?);
                Some(format!("mcp__{server}__{name}"))
            });
        // All that was said about the step, before and now; but another step
        // than the one that ran under this id only has what is said now.
        let mut asked = if tool.done {
            ToolState::default()
        } else {
            tool.clone()
        };
        asked.merge(call);
        let nothing = mcp.is_none() && asked.says_nothing(&self.cwd);
        let body = tool_body(&asked, &self.cwd, mcp);

        if let Some(id) = tool_id.as_ref().filter(|_| !has_place) {
            if !tool.started {
                out.extend(self.start_tool(id, &mut tool));
            }
            self.tools.insert(id.clone(), tool);
        }
        if nothing {
            let outcome = match pick_option(&options, DecisionKind::Deny) {
                Some(id) => json!({ "outcome": "selected", "optionId": id }),
                None => json!({ "outcome": "cancelled" }),
            };
            out.push(Out::Send(Self::reply(
                rpc_id,
                json!({ "outcome": outcome }),
            )));
            let text = format!(
                "{} asked for approval without saying for what, so it was refused",
                self.agent
            );
            out.push(Self::notice(NoticeLevel::Warning, text));
            out.extend(tool_id.iter().flat_map(|id| self.step_refused(id)));
            return out;
        }

        let ItemBody::ToolCall {
            tool: name,
            tool_kind,
            title,
            input: Value::Object(mut input),
            ..
        } = body
        else {
            return out;
        };
        // A call that carries a command is shown with it, whatever kind of
        // step the agent says it is. One the agent only names is no command.
        let command = command_of(&asked.raw_input);
        if asked.raw_input.get(COMMAND_IS_TITLE).is_none() {
            input.remove(COMMAND_IS_TITLE);
        }
        match &command {
            Some(command) => put(&mut input, "command", json!(command)),
            None if asked.raw_input.get("command").is_none() => {
                input.remove("command");
            }
            None => {}
        }
        // Where the agent says the step goes, besides the file in its input.
        let file = input.get("file_path").and_then(Value::as_str);
        let file = file.map(|f| relative(f, &self.cwd));
        // The changes it sends along name files too.
        let changed = asked.content.iter().filter(|c| c["type"] == "diff");
        let mut locations: Vec<&str> = Vec::new();
        for place in asked.locations.iter().chain(changed) {
            let Some(path) = place.get("path").and_then(Value::as_str) else {
                continue;
            };
            if path != self.cwd
                && file.as_ref() != Some(&relative(path, &self.cwd))
                && !locations.contains(&path)
            {
                locations.push(path);
            }
        }
        let request_title = match tool_kind {
            ToolKind::Command => format!(
                "Shell: {}",
                one_line(command.as_deref().unwrap_or(&title), 200)
            ),
            ToolKind::Mcp => {
                let rest = name.strip_prefix("mcp__").unwrap_or(&name);
                format!("MCP: {}", rest.replacen("__", " · ", 1))
            }
            _ if command.is_some() => {
                format!(
                    "{name}: {}",
                    one_line(command.as_deref().unwrap_or_default(), 200)
                )
            }
            ToolKind::FileChange => format!(
                "{name}: {}",
                one_line(file.as_deref().unwrap_or(&title), 200,)
            ),
            _ if title.eq_ignore_ascii_case(&name) => name.clone(),
            _ => format!("{name}: {}", one_line(&title, 200)),
        };
        if !locations.is_empty() {
            put(&mut input, "locations", json!(locations));
        }
        let mut detail = json!({ "tool": name, "input": input, "decision_reason": Value::Null,
                                 "always": "", "covers": covers });
        // The agent's own words, whole, where the card doesn't have them yet.
        let said = asked.title.trim();
        let mcp = name.strip_prefix("mcp__").and_then(|n| n.split_once("__"));
        let as_kiro = mcp.map(|(server, tool)| format!("@{server}/{tool}"));
        if !said.is_empty()
            && as_kiro.as_deref() != Some(said)
            && !request_title.contains(said)
            && !said.eq_ignore_ascii_case(&name)
            && command.as_deref() != Some(said)
        {
            detail["title"] = json!(said);
        }
        // Its name for the tool, where we call it something else.
        let own = asked.name.as_deref().unwrap_or_default();
        let shell = tool_kind == ToolKind::Command && matches!(own, "bash" | "shell");
        if !own.is_empty() && !own.eq_ignore_ascii_case(&name) && !shell {
            detail["name"] = json!(own);
        }
        let words = content_words(&asked.content);
        if !words.is_empty() {
            detail["text"] = json!(words);
        }
        let diff = diff_text(&asked.content, &self.cwd);
        if !diff.is_empty() {
            detail["diff"] = json!(diff);
        }
        let mut canonical = Vec::new();
        let has = |k: &str| options.iter().any(|(kind, _)| kind == k);
        if has("allow_once") {
            canonical.push(DecisionKind::AllowOnce);
        }
        if has("allow_always") {
            canonical.push(DecisionKind::AllowSession);
        }
        if has("reject_once") || has("reject_always") {
            canonical.push(DecisionKind::Deny);
        }
        // Rejecting and cancelling the turn works with any agent.
        canonical.push(DecisionKind::DenyAndStop);
        if canonical.len() == 1 && options.is_empty() {
            canonical.insert(0, DecisionKind::AllowOnce);
        }
        let native_id = match self.open_request(
            rpc_id,
            OpenRequestKind::Permission { options },
            tool_id.clone(),
            helpers::of(call),
        ) {
            Ok(id) => id,
            Err(refused) => {
                out.extend(refused);
                return out;
            }
        };
        out.push(Out::Event(HarnessEvent::RequestOpened {
            native_id,
            kind: if tool_kind == ToolKind::FileChange {
                RequestKind::FileChangeApproval
            } else {
                RequestKind::ToolApproval
            },
            title: request_title,
            detail,
            options: canonical,
            related_item: tool_id,
        }));
        out
    }
}

// -- helpers -----------------------------------------------------------------

fn id_string(id: &Value) -> String {
    match id {
        Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

/// Put what we read out of a call beside what is in it: a value already there
/// under that name stays too.
fn put(input: &mut Map<String, Value>, key: &str, value: Value) {
    let sent = input.insert(key.to_owned(), value);
    if let Some(sent) = sent.filter(|v| !v.is_null() && *v != input[key]) {
        let mut name = format!("{key} (as sent)");
        while input.contains_key(&name) {
            name.push('*');
        }
        input.insert(name, sent);
    }
}

fn str_at(v: &Value, key: &str) -> String {
    v.get(key)
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned()
}

fn is_empty(v: &Value) -> bool {
    match v {
        Value::Null => true,
        Value::Object(m) => m.is_empty(),
        _ => false,
    }
}

/// A `select` config option → setting (grouped or flat option lists).
fn config_select(opt: &Value) -> Option<Setting> {
    if opt.get("type").and_then(Value::as_str) != Some("select") {
        return None;
    }
    let mut values = Vec::new();
    for o in opt.get("options").and_then(Value::as_array)? {
        match o.get("options").and_then(Value::as_array) {
            Some(group) => values.extend(
                group
                    .iter()
                    .filter_map(|g| g.get("value").and_then(Value::as_str).map(str::to_owned)),
            ),
            None => values.extend(o.get("value").and_then(Value::as_str).map(str::to_owned)),
        }
    }
    Some(Setting::ConfigOption {
        id: opt.get("id").and_then(Value::as_str)?.to_owned(),
        current: str_at(opt, "currentValue"),
        values,
    })
}

/// More calls left running than this aren't told apart: one of them keeps
/// the agent as well as all of them.
const MAX_LEFT_RUNNING: usize = 256;

/// Closed calls whose late updates are waited for; past that one may show a
/// second row.
const MAX_RETIRED: usize = 1024;

/// A prompt's content blocks, its images as `(mime, base64)`.
fn prompt_blocks(text: &str, images: &[(String, String)]) -> Vec<Value> {
    let mut blocks = vec![json!({ "type": "text", "text": text })];
    blocks.extend(
        images
            .iter()
            .map(|(mime, data)| json!({ "type": "image", "mimeType": mime, "data": data })),
    );
    blocks
}

/// Exact id, or `provider/<id>` when the user named a bare model.
fn resolve_model(wanted: &str, values: &[String]) -> Option<String> {
    if values.is_empty() || values.iter().any(|v| v == wanted) {
        return Some(wanted.to_owned());
    }
    values
        .iter()
        .find(|v| v.rsplit('/').next() == Some(wanted))
        .cloned()
}

/// Pick the agent's option id for a canonical decision.
fn pick_option(options: &[(String, String)], decision: DecisionKind) -> Option<String> {
    let order: &[&str] = match decision {
        // A yes for once never becomes one for always.
        DecisionKind::AllowOnce => &["allow_once"],
        DecisionKind::AllowSession => &["allow_always", "allow_once"],
        DecisionKind::Deny | DecisionKind::DenyAndStop => &["reject_once", "reject_always"],
    };
    order.iter().find_map(|k| {
        options
            .iter()
            .find(|(kind, _)| kind == k)
            .map(|(_, id)| id.clone())
    })
}

/// Split trailing ASCII digits so `q1, q2, …, q10` sort numerically rather
/// than lexicographically (`q1, q10, q2`).
fn natural_key(s: &str) -> (&str, Option<u64>) {
    let digits_start = s.rfind(|c: char| !c.is_ascii_digit()).map_or(0, |i| i + 1);
    if digits_start < s.len()
        && let Ok(n) = s[digits_start..].parse::<u64>()
    {
        return (&s[..digits_start], Some(n));
    }
    (s, None)
}

fn titled_enum_options(arr: &[Value]) -> Option<Vec<(QuestionOption, String)>> {
    let mut out = Vec::with_capacity(arr.len());
    for item in arr {
        let const_val = item.get("const").and_then(Value::as_str)?.to_owned();
        let title = item
            .get("title")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .unwrap_or(&const_val)
            .to_owned();
        let description = str_at(item, "description");
        out.push((
            QuestionOption {
                label: title,
                description,
            },
            const_val,
        ));
    }
    (!out.is_empty()).then_some(out)
}

fn plain_enum_options(arr: &[Value]) -> Option<Vec<(QuestionOption, String)>> {
    let mut out = Vec::with_capacity(arr.len());
    for item in arr {
        let s = item.as_str()?.to_owned();
        out.push((
            QuestionOption {
                label: s.clone(),
                description: String::new(),
            },
            s,
        ));
    }
    (!out.is_empty()).then_some(out)
}

fn single_select_options(prop: &Value) -> Option<Vec<(QuestionOption, String)>> {
    let ty = prop.get("type").and_then(Value::as_str);
    if !matches!(ty, None | Some("string")) {
        return None;
    }
    if let Some(arr) = prop.get("oneOf").and_then(Value::as_array) {
        return titled_enum_options(arr);
    }
    if let Some(arr) = prop.get("enum").and_then(Value::as_array) {
        return plain_enum_options(arr);
    }
    None
}

fn multi_select_options(prop: &Value) -> Option<Vec<(QuestionOption, String)>> {
    if prop.get("type").and_then(Value::as_str) != Some("array") {
        return None;
    }
    let items = prop.get("items")?;
    let item_ty = items.get("type").and_then(Value::as_str);
    if !matches!(item_ty, None | Some("string")) {
        return None;
    }
    if let Some(arr) = items.get("anyOf").and_then(Value::as_array) {
        return titled_enum_options(arr);
    }
    if let Some(arr) = items.get("enum").and_then(Value::as_array) {
        return plain_enum_options(arr);
    }
    None
}

fn is_plain_string_schema(prop: &Value) -> bool {
    prop.get("type").and_then(Value::as_str) == Some("string")
        && prop.get("oneOf").is_none()
        && prop.get("enum").is_none()
}

/// Parse an ACP `elicitation/create` (`mode: "form"`) request into canonical
/// `Question`s and field encoders for mapping the user's answers back.
fn parse_elicitation_form(p: &Value) -> Result<(Vec<Question>, Vec<ElicitationField>), String> {
    let schema = p
        .get("requestedSchema")
        .filter(|v| v.is_object())
        .ok_or_else(|| "elicitation/create requires requestedSchema".to_owned())?;
    if let Some(ty) = schema.get("type").and_then(Value::as_str)
        && ty != "object"
    {
        return Err(format!("unsupported requestedSchema.type `{ty}`"));
    }
    let props = schema
        .get("properties")
        .and_then(Value::as_object)
        .filter(|m| !m.is_empty())
        .ok_or_else(|| {
            "elicitation/create requires non-empty requestedSchema.properties".to_owned()
        })?;
    let required: HashSet<&str> = schema
        .get("required")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect();

    let mut keys: Vec<&String> = props.keys().collect();
    keys.sort_by(|a, b| (natural_key(a), a.as_str()).cmp(&(natural_key(b), b.as_str())));

    // Pair `<key>` select fields with optional `<key>_other` string fields
    // (Antigravity's `ask_question` schema) into a single `allow_other` question.
    let mut paired_other: HashMap<&str, String> = HashMap::new();
    let mut consumed_other: HashSet<String> = HashSet::new();
    for key in &keys {
        let prop = &props[*key];
        if single_select_options(prop).is_none() && multi_select_options(prop).is_none() {
            continue;
        }
        let other_key = format!("{key}_other");
        if !required.contains(other_key.as_str())
            && let Some(other_prop) = props.get(&other_key)
            && is_plain_string_schema(other_prop)
        {
            paired_other.insert(key.as_str(), other_key.clone());
            consumed_other.insert(other_key);
        }
    }

    let active_keys: Vec<&String> = keys
        .into_iter()
        .filter(|k| !consumed_other.contains(k.as_str()))
        .collect();
    let total = active_keys.len();
    let message = str_at(p, "message").trim().to_owned();

    let mut questions = Vec::with_capacity(total);
    let mut fields = Vec::with_capacity(total);

    for key in active_keys {
        let prop = &props[key];
        let other_key = paired_other.get(key.as_str()).cloned();
        let (options, multi_select, allow_other, kind) =
            if let Some(opts) = single_select_options(prop) {
                let (q_opts, pairs): (Vec<_>, Vec<_>) = opts
                    .into_iter()
                    .map(|(opt, val)| {
                        let pair = (opt.label.clone(), val);
                        (opt, pair)
                    })
                    .unzip();
                let allow_other = other_key.is_some();
                (
                    q_opts,
                    false,
                    allow_other,
                    ElicitationFieldKind::SingleSelect {
                        options: pairs,
                        other_key,
                    },
                )
            } else if let Some(opts) = multi_select_options(prop) {
                let (q_opts, pairs): (Vec<_>, Vec<_>) = opts
                    .into_iter()
                    .map(|(opt, val)| {
                        let pair = (opt.label.clone(), val);
                        (opt, pair)
                    })
                    .unzip();
                let allow_other = other_key.is_some();
                (
                    q_opts,
                    true,
                    allow_other,
                    ElicitationFieldKind::MultiSelect {
                        options: pairs,
                        other_key,
                    },
                )
            } else {
                match prop.get("type").and_then(Value::as_str) {
                    Some("boolean") => (
                        vec![
                            QuestionOption {
                                label: "Yes".into(),
                                description: String::new(),
                            },
                            QuestionOption {
                                label: "No".into(),
                                description: String::new(),
                            },
                        ],
                        false,
                        false,
                        ElicitationFieldKind::Boolean,
                    ),
                    Some("string") => (vec![], false, true, ElicitationFieldKind::String),
                    Some("integer") => (vec![], false, true, ElicitationFieldKind::Integer),
                    Some("number") => (vec![], false, true, ElicitationFieldKind::Number),
                    other => {
                        return Err(format!(
                            "unsupported elicitation schema for `{key}` (type: {})",
                            other.unwrap_or("missing")
                        ));
                    }
                }
            };

        let raw_title = str_at(prop, "title").trim().to_owned();
        let raw_desc = str_at(prop, "description").trim().to_owned();
        let (header, question) = if total == 1 {
            let q = match (raw_title.is_empty(), raw_desc.is_empty()) {
                (false, false) => format!("{raw_title} — {raw_desc}"),
                (false, true) => raw_title,
                (true, false) => raw_desc,
                (true, true) => {
                    if !message.is_empty() {
                        message.clone()
                    } else {
                        key.clone()
                    }
                }
            };
            (String::new(), q)
        } else {
            match (raw_title.is_empty(), raw_desc.is_empty()) {
                (false, false) if raw_title.chars().count() <= 24 => (raw_title, raw_desc),
                (false, false) => (String::new(), format!("{raw_title} — {raw_desc}")),
                (false, true) => {
                    let header = if !raw_title.ends_with('?') && raw_title.chars().count() <= 24 {
                        raw_title.clone()
                    } else {
                        String::new()
                    };
                    (header, raw_title)
                }
                (true, false) => (String::new(), raw_desc),
                (true, true) => (String::new(), key.clone()),
            }
        };

        questions.push(Question {
            id: key.clone(),
            header,
            question,
            options,
            multi_select,
            allow_other,
            secret: false,
        });
        fields.push(ElicitationField {
            key: key.clone(),
            kind,
        });
    }

    // What the form is about, unless it only counts the questions.
    if let Some(first) = questions.first_mut()
        && !message.is_empty()
        && !first.question.contains(&message)
        && !counts_questions(&message)
    {
        first.question = format!("{message}\n\n{}", first.question);
    }
    Ok((questions, fields))
}

/// "The agent has 2 questions." says nothing the form doesn't.
fn counts_questions(message: &str) -> bool {
    let count = message.strip_prefix("The agent has ").and_then(|m| {
        m.strip_suffix(" questions.")
            .or(m.strip_suffix(" question."))
    });
    count.is_some_and(|n| n == "a" || n.parse::<u32>().is_ok())
}

fn encode_elicitation_content(fields: &[ElicitationField], reply: Option<&RequestReply>) -> Value {
    let mut map = Map::new();
    let answers = reply.map(|r| r.answers.as_slice()).unwrap_or(&[]);
    for field in fields {
        let Some(qa) = answers.iter().find(|a| a.id == field.key) else {
            continue;
        };
        if qa.answers.is_empty() {
            continue;
        }
        match &field.kind {
            ElicitationFieldKind::SingleSelect { options, other_key } => {
                let mut picked: Option<&str> = None;
                let mut other: Vec<&str> = Vec::new();
                for ans in &qa.answers {
                    if picked.is_none()
                        && let Some((_, val)) = options.iter().find(|(label, _)| label == ans)
                    {
                        picked = Some(val.as_str());
                    } else {
                        other.push(ans.as_str());
                    }
                }
                if let Some(val) = picked {
                    map.insert(field.key.clone(), json!(val));
                }
                if !other.is_empty() {
                    let joined = other.join(", ");
                    if let Some(ok) = other_key {
                        map.insert(ok.clone(), json!(joined));
                    } else if picked.is_none() {
                        map.insert(field.key.clone(), json!(joined));
                    }
                }
            }
            ElicitationFieldKind::MultiSelect { options, other_key } => {
                let mut picked: Vec<&str> = Vec::new();
                let mut other: Vec<&str> = Vec::new();
                for ans in &qa.answers {
                    if let Some((_, val)) = options.iter().find(|(label, _)| label == ans) {
                        picked.push(val.as_str());
                    } else {
                        other.push(ans.as_str());
                    }
                }
                if !picked.is_empty() || other_key.is_none() {
                    map.insert(field.key.clone(), json!(picked));
                }
                if !other.is_empty()
                    && let Some(ok) = other_key
                {
                    map.insert(ok.clone(), json!(other.join(", ")));
                }
            }
            ElicitationFieldKind::Boolean => {
                let yes = qa.answers.first().is_some_and(|a| {
                    a.eq_ignore_ascii_case("yes") || a.eq_ignore_ascii_case("true")
                });
                map.insert(field.key.clone(), json!(yes));
            }
            ElicitationFieldKind::String => {
                map.insert(field.key.clone(), json!(qa.answers.join(", ")));
            }
            ElicitationFieldKind::Integer => {
                let text = qa.answers.first().map(|s| s.trim()).unwrap_or_default();
                let val = match text.parse::<i64>() {
                    Ok(n) => json!(n),
                    Err(_) => json!(text),
                };
                map.insert(field.key.clone(), val);
            }
            ElicitationFieldKind::Number => {
                let text = qa.answers.first().map(|s| s.trim()).unwrap_or_default();
                let val = match text.parse::<f64>().ok().filter(|n| n.is_finite()) {
                    Some(n) => json!(n),
                    None => json!(text),
                };
                map.insert(field.key.clone(), val);
            }
        }
    }
    Value::Object(map)
}

/// Text of a `ContentBlock` (text and resource links; media is skipped).
fn content_text(block: &Value) -> String {
    match block.get("type").and_then(Value::as_str) {
        Some("text") => str_at(block, "text"),
        Some("resource_link") => {
            let uri = str_at(block, "uri");
            let name = block.get("name").and_then(Value::as_str).unwrap_or(&uri);
            format!("[{name}]({uri})")
        }
        Some("resource") => block
            .pointer("/resource/text")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned(),
        _ => String::new(),
    }
}

/// What a step's content says, without its diffs; what isn't text is named.
fn content_words(content: &[Value]) -> String {
    let words = content.iter().filter_map(|b| {
        let block = match b.get("type").and_then(Value::as_str) {
            Some("diff") => return None,
            Some("content") => b.get("content")?,
            _ => b,
        };
        let text = content_text(block);
        let kind = str_at(block, "type");
        match kind.as_str() {
            _ if !text.trim().is_empty() => Some(text),
            "text" | "" => None,
            _ => Some(format!("[{}: not shown here]", one_line(&kind, 60))),
        }
    });
    words.collect::<Vec<_>>().join("\n")
}

fn relative(path: &str, cwd: &str) -> String {
    let prefix = format!("{}/", cwd.trim_end_matches('/'));
    path.strip_prefix(&prefix).unwrap_or(path).to_owned()
}

/// Minimal unified diff of a whole-text replacement (no context lines).
fn unified_diff(path: &str, old: &str, new: &str) -> String {
    let a: Vec<&str> = old.lines().collect();
    let b: Vec<&str> = new.lines().collect();
    let head = a.iter().zip(&b).take_while(|(x, y)| x == y).count();
    let tail = a[head..]
        .iter()
        .rev()
        .zip(b[head..].iter().rev())
        .take_while(|(x, y)| x == y)
        .count();
    let (del, add) = (&a[head..a.len() - tail], &b[head..b.len() - tail]);
    // A zero-length range starts at the line before it.
    let start = |n: usize| if n == 0 { head } else { head + 1 };
    let mut out = format!(
        "--- a/{path}\n+++ b/{path}\n@@ -{},{} +{},{} @@\n",
        start(del.len()),
        del.len(),
        start(add.len()),
        add.len()
    );
    for l in del {
        out.push_str(&format!("-{l}\n"));
    }
    for l in add {
        out.push_str(&format!("+{l}\n"));
    }
    out
}

/// Unified diffs for the `diff` blocks of a tool call's content.
fn diff_text(content: &[Value], cwd: &str) -> String {
    content
        .iter()
        .filter(|b| b.get("type").and_then(Value::as_str) == Some("diff"))
        .map(|b| {
            unified_diff(
                &relative(&str_at(b, "path"), cwd),
                b.get("oldText").and_then(Value::as_str).unwrap_or_default(),
                &str_at(b, "newText"),
            )
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// The pictures among a tool call's content blocks (an image it read, a
/// screenshot).
fn tool_images(tool: &ToolState) -> Vec<loft_harness::ToolImage> {
    tool.content
        .iter()
        .filter(|b| b.get("type").and_then(Value::as_str) == Some("content"))
        .filter_map(|b| loft_harness::ToolImage::from_block(b.get("content")?))
        .collect()
}

/// Output text of a tool call: its content blocks (text, then diffs), else a
/// textual `rawOutput`.
fn tool_output(tool: &ToolState, cwd: &str) -> String {
    if helpers::begun_by(tool).is_some() {
        // Not what the agent is told about waiting for it.
        return helpers::RECEIPT.to_owned();
    }
    let text: Vec<String> = tool
        .content
        .iter()
        .filter(|b| b.get("type").and_then(Value::as_str) == Some("content"))
        .map(|b| content_text(b.get("content").unwrap_or(&Value::Null)))
        .filter(|t| !t.is_empty())
        .collect();
    let mut out = text.join("\n");
    let diff = diff_text(&tool.content, cwd);
    if !diff.is_empty() {
        if !out.is_empty() {
            out.push('\n');
        }
        out.push_str(&diff);
    }
    if out.is_empty() {
        out = match &tool.raw_output {
            Value::String(s) => s.clone(),
            v => ["output", "stdout", "content", "result"]
                .iter()
                .find_map(|k| v.get(*k).and_then(Value::as_str))
                .unwrap_or_default()
                .to_owned(),
        };
    }
    out
}

/// `mcp__<server>__<tool>` for MCP tools of servers we attached. Agents name
/// them differently: Claude-style `mcp__server__tool`, OpenCode
/// `server_tool`, Antigravity `mcp_server_tool`, Gemini
/// `tool (server MCP Server)`, and Kiro `@server/tool` (with
/// `_meta.kiro.serverName`). For display only.
fn mcp_tool_name(tool: &ToolState, servers: &[&str], is_kiro: bool) -> Option<String> {
    let name = tool.name.as_deref().unwrap_or_default();
    for candidate in [name, tool.title.as_str()] {
        if let Some(rest) = candidate.strip_prefix("mcp__")
            && rest.contains("__")
        {
            return Some(candidate.to_owned());
        }
    }
    for server in servers {
        for candidate in [name, tool.title.as_str()] {
            if let Some(t) = candidate
                .strip_prefix(&format!("mcp_{server}_"))
                .or_else(|| candidate.strip_prefix(&format!("{server}_")))
                && !t.is_empty()
                && !t.contains(' ')
            {
                return Some(format!("mcp__{server}__{t}"));
            }
        }
        let suffix = format!(" ({server} MCP Server)");
        if let Some(t) = tool.title.strip_suffix(&suffix) {
            return Some(format!("mcp__{server}__{t}"));
        }
    }
    if let Some(server) = tool.kiro_server.as_deref()
        && servers.contains(&server)
        && let Some(t) = tool.title.strip_prefix(&format!("@{server}/"))
        && !t.is_empty()
        && !t.contains(' ')
    {
        return Some(format!("mcp__{server}__{t}"));
    }
    if is_kiro && tool.kind.as_deref().unwrap_or("other") == "other" {
        for server in servers {
            if let Some(t) = tool.title.strip_prefix(&format!("@{server}/"))
                && !t.is_empty()
                && !t.contains(' ')
            {
                return Some(format!("mcp__{server}__{t}"));
            }
        }
    }
    None
}

fn capitalize(s: &str) -> String {
    let mut chars = s.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
        None => String::new(),
    }
}

/// A word of a command as a shell takes it for one: `rm "a b"` isn't
/// `rm a b`, and whoever is asked about it has to see that.
fn as_one_word(word: &str) -> std::borrow::Cow<'_, str> {
    let is_plain = |c: char| c.is_alphanumeric() || "-_./:=@%+,~".contains(c);
    if !word.is_empty() && word.chars().all(is_plain) {
        return word.into();
    }
    format!("'{}'", word.replace('\'', r"'\''")).into()
}

/// The command a call's input carries, by the names agents give it.
fn command_of(input: &Value) -> Option<String> {
    let text = |key: &str| {
        let value = input.get(key)?;
        let words = || {
            let words = value.as_array()?.iter();
            let words = words.map(|word| Some(as_one_word(word.as_str()?)));
            Some(words.collect::<Option<Vec<_>>>()?.join(" "))
        };
        let text = value.as_str().map(str::to_owned).or_else(words)?;
        (!text.is_empty()).then_some(text)
    };
    ["command", "cmd", "CommandLine", "command_line"]
        .into_iter()
        .find_map(text)
}

/// Canonical tool-call body from the merged ACP state; `mcp` is the call's
/// `mcp__<server>__<tool>` when it is one to an MCP server.
fn tool_body(tool: &ToolState, cwd: &str, mcp: Option<String>) -> ItemBody {
    let kind = tool.kind.as_deref().unwrap_or("other");
    let raw = &tool.raw_input;
    let mut input = match raw {
        Value::Object(m) => m.clone(),
        Value::Null => Map::new(),
        other => {
            let mut m = Map::new();
            m.insert("input".into(), other.clone());
            m
        }
    };
    let raw_str = |keys: &[&str]| {
        keys.iter()
            .find_map(|k| raw.get(*k).and_then(Value::as_str))
            .map(str::to_owned)
    };
    let location = tool
        .locations
        .first()
        .and_then(|l| l.get("path"))
        .and_then(Value::as_str)
        .map(str::to_owned);

    if let Some(full) = mcp {
        return ItemBody::ToolCall {
            tool: full.clone(),
            tool_kind: ToolKind::Mcp,
            title: full,
            input: Value::Object(input),
            output: None,
            is_error: false,
            images: Vec::new(),
        };
    }
    let name = tool.name.as_deref().unwrap_or_default();
    let (tool_name, tool_kind) = match kind {
        "execute" => ("Shell".to_owned(), ToolKind::Command),
        // Whatever the agent calls it: a yes to edits is none to these.
        "delete" | "move" => (capitalize(kind), ToolKind::FileChange),
        "edit" => (
            if name.is_empty() {
                capitalize(kind)
            } else {
                capitalize(name)
            },
            ToolKind::FileChange,
        ),
        "read" => ("Read".to_owned(), ToolKind::FileRead),
        "search" => (
            if name.is_empty() {
                "Search".to_owned()
            } else {
                capitalize(name)
            },
            ToolKind::Search,
        ),
        "fetch" => ("WebFetch".to_owned(), ToolKind::WebFetch),
        _ if matches!(name, "todowrite" | "todo_write" | "TodoWrite") => {
            ("TodoWrite".to_owned(), ToolKind::Todo)
        }
        _ if matches!(
            name,
            "task" | "Task" | "agent" | "subagent" | "invoke_subagent"
        ) =>
        {
            ("Agent".to_owned(), ToolKind::Subagent)
        }
        _ if matches!(name, "ask_question" | "AskUserQuestion") => {
            ("AskUserQuestion".to_owned(), ToolKind::Other)
        }
        _ => (
            if name.is_empty() {
                capitalize(kind)
            } else {
                capitalize(name)
            },
            ToolKind::Other,
        ),
    };
    match tool_kind {
        ToolKind::Command => {
            if let Some(c) = command_of(raw) {
                put(&mut input, "command", json!(c));
            }
        }
        ToolKind::FileChange | ToolKind::FileRead => {
            // Where the call goes, before where the agent says it goes.
            let path = raw_str(&[
                "file_path",
                "filePath",
                "path",
                "absolute_path",
                "Path",
                "TargetFile",
            ])
            .or_else(|| location.clone());
            if let Some(p) = path {
                put(&mut input, "file_path", json!(p));
            }
        }
        _ => {}
    }
    // A bare title ("shell", "glob", "Run invoke_subagent") says nothing: show
    // the real argument.
    let generic = tool.title.is_empty()
        || tool.title.eq_ignore_ascii_case(name)
        || tool.title.eq_ignore_ascii_case(&tool_name)
        || tool.title.eq_ignore_ascii_case(kind)
        || tool
            .title
            .strip_prefix("Run ")
            .is_some_and(|rest| rest.eq_ignore_ascii_case(name));
    // Keep the full command in `input["command"]` when the agent only put it
    // in `title`, so collapsing `title` to one line still lets the user open
    // and inspect the whole command.
    if tool_kind == ToolKind::Command && !generic && !input.contains_key("command") {
        input.insert("command".into(), json!(tool.title.clone()));
        input.insert(COMMAND_IS_TITLE.into(), json!(true));
    }
    let title = if generic {
        match tool_kind {
            ToolKind::Command => input
                .get("command")
                .and_then(Value::as_str)
                .map(str::to_owned),
            ToolKind::FileChange | ToolKind::FileRead => input
                .get("file_path")
                .and_then(Value::as_str)
                .map(|p| relative(p, cwd)),
            ToolKind::Subagent => raw_str(&[
                "Role",
                "role",
                "description",
                "Prompt",
                "prompt",
                "TypeName",
                "type_name",
            ]),
            _ => raw_str(&[
                "Role",
                "role",
                "pattern",
                "query",
                "url",
                "path",
                "description",
                "prompt",
                "Prompt",
            ])
            .or_else(|| {
                raw.pointer("/questions/0/question")
                    .and_then(Value::as_str)
                    .map(str::to_owned)
            })
            .or_else(|| {
                // Code-mode tools (OpenCode `execute`): the first line.
                raw_str(&["code"]).and_then(|code| {
                    code.lines()
                        .map(str::trim)
                        .find(|l| !l.is_empty())
                        .map(|l| l.chars().take(100).collect())
                })
            }),
        }
        .unwrap_or_else(|| {
            if tool.title.is_empty() {
                tool_name.clone()
            } else {
                tool.title.clone()
            }
        })
    } else {
        tool.title.clone()
    };
    let title = one_line(&title, 200);
    ItemBody::ToolCall {
        tool: tool_name,
        tool_kind,
        title,
        input: Value::Object(input),
        output: None,
        is_error: false,
        images: Vec::new(),
    }
}

fn parse_semver(s: &str) -> Option<(u64, u64, u64)> {
    let core = s.split(['-', '+']).next()?;
    let mut parts = core.split('.');
    let major = parts.next()?.parse().ok()?;
    let minor = parts.next()?.parse().ok()?;
    let patch = parts.next().unwrap_or("0").parse().ok()?;
    Some((major, minor, patch))
}

fn is_daemon_tool(tool: &ToolState) -> bool {
    tool.raw_input
        .get("IsDaemon")
        .and_then(Value::as_bool)
        .unwrap_or(false)
}

fn background_tool_label(tool: &ToolState) -> String {
    let raw = &tool.raw_input;
    for key in ["toolSummary", "CommandLine", "command", "Prompt", "prompt"] {
        if let Some(v) = raw.get(key).and_then(Value::as_str)
            && !v.trim().is_empty()
        {
            return one_line(v, 120);
        }
    }
    if !tool.title.trim().is_empty() {
        return one_line(&tool.title, 120);
    }
    tool.name
        .as_deref()
        .filter(|s| !s.is_empty())
        .map(|s| one_line(s, 120))
        .unwrap_or_else(|| "a background task".to_owned())
}

fn subagent_label(tool: &ToolState) -> String {
    for key in ["Role", "role", "TypeName", "type_name"] {
        if let Some(v) = tool.raw_input.get(key).and_then(Value::as_str)
            && !v.trim().is_empty()
        {
            return one_line(v, 120);
        }
    }
    "subagent".to_owned()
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

/// The effort levels a session's current model offers (its `thought_level`
/// select, without `default`), in the agent's order; `None` when it has no
/// such option.
pub fn offered_efforts(result: &Value) -> Option<Vec<String>> {
    let opt = result
        .get("configOptions")?
        .as_array()?
        .iter()
        .find(|o| o.get("category").and_then(Value::as_str) == Some("thought_level"))?;
    let Setting::ConfigOption { values, .. } = config_select(opt)? else {
        return None;
    };
    Some(values.into_iter().filter(|v| v != "default").collect())
}

/// Whether a session that the agent lists is one of its helpers'.
pub fn is_helpers(session: &Value) -> bool {
    helpers::of(session).is_some()
}

/// `initialize`'s params: what Agentloft is and what it offers the agent.
pub fn initialize_params() -> Value {
    json!({
        "protocolVersion": PROTOCOL_VERSION,
        // The agent uses its own file system and shell tools.
        "clientCapabilities": {
            "fs": { "readTextFile": false, "writeTextFile": false },
            "terminal": false,
            "elicitation": { "form": {} },
        },
        "clientInfo": { "name": "agentloft", "title": "Agentloft", "version": env!("CARGO_PKG_VERSION") },
    })
}

/// The modes a session offers: a `configOptions` mode select (flat or
/// grouped options) or the legacy `modes.availableModes` list. With them what
/// only starting the agent another way gives.
pub fn offered_modes(result: &Value, agent: &str) -> Vec<ModeInfo> {
    let text = |v: &Value, key: &str| v.get(key).and_then(Value::as_str).map(str::to_owned);
    let select = result
        .get("configOptions")
        .and_then(Value::as_array)
        .and_then(|options| {
            options.iter().find(|o| {
                let category = text(o, "category").or_else(|| text(o, "id"));
                category.as_deref() == Some("mode") && text(o, "type").as_deref() == Some("select")
            })
        });
    let listed: Vec<(&Value, &str)> = match select {
        Some(select) => list_of(select, "options")
            .flat_map(|o| match o.get("options").and_then(Value::as_array) {
                Some(group) => group.iter().collect(),
                None => vec![o],
            })
            .map(|o| (o, "value"))
            .collect(),
        None => list_of(&result["modes"], "availableModes")
            .map(|o| (o, "id"))
            .collect(),
    };
    let mut modes = loft_harness::modes::tidy(listed.into_iter().filter_map(|(mode, key)| {
        let id = text(mode, key)?;
        let (level, at_least) = mode_level(&id, agent);
        Some(ModeInfo {
            level,
            at_least,
            name: text(mode, "name").unwrap_or_default(),
            description: text(mode, "description"),
            id: Some(id),
        })
    }));
    let has_full = |m: &ModeInfo| m.level == Some(PermissionMode::FullAccess);
    if matches!(agent, HarnessId::ANTIGRAVITY | HarnessId::KIRO)
        && !modes.is_empty()
        && !modes.iter().any(has_full)
    {
        modes.push(ModeInfo {
            name: "Full access".into(),
            level: Some(PermissionMode::FullAccess),
            ..Default::default()
        });
    }
    modes
}

fn list_of<'a>(v: &'a Value, key: &str) -> impl Iterator<Item = &'a Value> {
    v.get(key).and_then(Value::as_array).into_iter().flatten()
}

/// How much one of `agent`'s modes lets it do, and whether that is only the
/// least of it. OpenCode's and Kiro's are agents, the person's own among them
/// and in place of the ones they come with, so a name says nothing. OpenCode
/// runs commands without asking in all of them, its plan too, unless its
/// settings say otherwise (`opencode debug agent build`, 1.19.6). An agent the
/// person added may call any mode "default" or "plan": it may do more in it.
fn mode_level(id: &str, agent: &str) -> (Option<PermissionMode>, bool) {
    match agent {
        HarnessId::OPENCODE if id == "build" => (Some(PermissionMode::AskAll), true),
        HarnessId::OPENCODE | HarnessId::KIRO => (None, false),
        HarnessId::ANTIGRAVITY | HarnessId::COPILOT => (loft_harness::modes::level(id), false),
        _ => {
            let level = loft_harness::modes::level(id);
            let more = level.is_some_and(|level| level < PermissionMode::FullAccess);
            (level, more)
        }
    }
}

/// The longest name of whom models come from.
const MAX_GROUP: usize = 60;

/// Whom a model comes from by its name: "OpenCode Go / GLM 5.3", or
/// "OpenCode Go/GLM 5.3" where its id has two parts as well.
fn group_of(model: &loft_protocol::ModelInfo) -> Option<String> {
    let name = &model.display_name;
    let (group, rest) = name
        .split_once(" / ")
        .or_else(|| name.split_once('/').filter(|_| model.id.contains('/')))?;
    let group = line(group, MAX_GROUP + 1);
    let is_name = !group.is_empty() && group.chars().count() <= MAX_GROUP;
    (is_name && !rest.trim().is_empty()).then_some(group)
}

/// The models a session offers: a `configOptions` model select (flat or
/// grouped options) or the legacy `models.availableModels` list.
pub fn offered_models(result: &Value) -> Vec<loft_protocol::ModelInfo> {
    let info = |id: &str, name: Option<&str>, current: Option<&str>| loft_protocol::ModelInfo {
        id: id.to_owned(),
        display_name: name.unwrap_or(id).to_owned(),
        description: None,
        is_default: current == Some(id),
        ..Default::default()
    };
    if let Some(select) = result
        .get("configOptions")
        .and_then(Value::as_array)
        .and_then(|opts| {
            opts.iter().find(|o| {
                o.get("category").and_then(Value::as_str) == Some("model")
                    || o.get("id").and_then(Value::as_str) == Some("model")
            })
        })
    {
        let current = select.get("currentValue").and_then(Value::as_str);
        let mut out = Vec::new();
        for opt in select
            .get("options")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            // Grouped options carry their own `options` list.
            let inner = opt.get("options").and_then(Value::as_array);
            for o in inner
                .map(|v| v.iter().collect::<Vec<_>>())
                .unwrap_or_else(|| vec![opt])
            {
                if let Some(id) = o.get("value").and_then(Value::as_str) {
                    let mut model = info(id, o.get("name").and_then(Value::as_str), current);
                    let own = inner.and_then(|_| opt.get("name")).and_then(Value::as_str);
                    let own = own.map(|own| line(own, MAX_GROUP));
                    let own = own.filter(|own| !own.is_empty());
                    model.group = own.or_else(|| group_of(&model));
                    if let Some(kiro) = o.pointer("/_meta/kiro")
                        && kiro["hasEffort"].as_bool() == Some(true)
                        && let Some(levels) = kiro["effortLevels"].as_array()
                    {
                        model.efforts = levels
                            .iter()
                            .filter_map(Value::as_str)
                            .filter(|level| *level != "default")
                            .map(str::to_owned)
                            .collect();
                        model.default_effort = kiro["defaultEffortLevel"]
                            .as_str()
                            .filter(|level| model.efforts.iter().any(|e| e == *level))
                            .map(str::to_owned);
                    }
                    out.push(model);
                }
            }
        }
        return out;
    }
    let Some(models) = result.get("models") else {
        return Vec::new();
    };
    let current = models.get("currentModelId").and_then(Value::as_str);
    models
        .get("availableModels")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|m| {
            let id = m.get("modelId").and_then(Value::as_str)?;
            Some(info(id, m.get("name").and_then(Value::as_str), current))
        })
        .collect()
}

/// Slash commands advertised in an ACP `available_commands_update` payload.
///
/// When `include_usage` is set (Antigravity), `/usage` is added if the agent
/// didn't list it: Agentloft renders `/usage` as a plan-quota card for it.
/// When `is_kiro` is set, `/compact` and `/context` (wired to Kiro's ACP
/// extension RPCs) are added if not already listed.
pub fn available_commands(
    update: &Value,
    include_usage: bool,
    is_kiro: bool,
) -> Vec<loft_protocol::SlashCommandInfo> {
    let mut commands: Vec<loft_protocol::SlashCommandInfo> = update
        .get("availableCommands")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|c| {
            let name = c
                .get("name")
                .and_then(Value::as_str)?
                .trim()
                .trim_start_matches('/');
            if name.is_empty() {
                return None;
            }
            let description = c
                .get("description")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned();
            let argument_hint = c
                .pointer("/input/hint")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned();
            let builtin = c
                .get("builtin")
                .and_then(Value::as_bool)
                .unwrap_or_else(|| {
                    c.pointer("/_meta/kiro/type").and_then(Value::as_str) != Some("skill")
                        && c.pointer("/_meta/kiro/resource/resourceType")
                            .and_then(Value::as_str)
                            != Some("skill")
                });
            Some(loft_protocol::SlashCommandInfo {
                name: name.to_owned(),
                description,
                argument_hint,
                builtin,
                insert: String::new(),
            })
        })
        .collect();
    let mut add_builtin = |name: &str, description: &str| {
        if !commands.iter().any(|c| c.name == name) {
            commands.push(loft_protocol::SlashCommandInfo {
                name: name.into(),
                description: description.into(),
                argument_hint: String::new(),
                builtin: true,
                insert: String::new(),
            });
        }
    };
    if include_usage {
        add_builtin("usage", "Show plan usage and quota limits");
    }
    if is_kiro {
        add_builtin(
            "compact",
            "Compact conversation history to reduce context usage",
        );
        add_builtin("context", "Show context window usage breakdown");
    }
    commands
}

/// Translate Kiro's `session_info_update` (`_meta.kiro.breakdown`) into the
/// footer `ContextUse` meter and the `/context` card payload.
fn kiro_context_info(u: &Value) -> Option<(ContextUse, Value)> {
    let kiro = u.pointer("/_meta/kiro")?;
    let breakdown = kiro.get("breakdown").filter(|b| b.is_object())?;
    let tok = |ptr: &str| breakdown.pointer(ptr).and_then(Value::as_u64).unwrap_or(0);
    let ctx_files = tok("/contextFiles/tokens");
    let mcp_tools = tok("/tools/mcp/tokens");
    let tools_total = tok("/tools/tokens");
    let builtin_tools = {
        let b = tok("/tools/builtin/tokens");
        if b == 0 && mcp_tools == 0 {
            tools_total
        } else {
            b
        }
    };
    let memory = tok("/memory/tokens");
    let prompts = tok("/yourPrompts/tokens");
    let responses = tok("/kiroResponses/tokens");
    let session_files = tok("/sessionFiles/tokens");
    let total =
        ctx_files + builtin_tools + mcp_tools + memory + prompts + responses + session_files;
    let pct = kiro
        .get("usagePercentage")
        .or_else(|| kiro.pointer("/contextUsage/usagePercentage"))
        .and_then(Value::as_f64)
        .unwrap_or(0.0);
    let max_tokens = if pct > 0.0 && total > 0 {
        ((total as f64) / (pct / 100.0)).round() as u64
    } else {
        total.max(1)
    };
    let mut categories = Vec::new();
    let mut push_cat = |id: &str, name: &str, tokens: u64, kind: &str| {
        if tokens > 0 {
            categories.push(json!({
                "id": id,
                "name": name,
                "tokens": tokens,
                "kind": kind,
            }));
        }
    };
    push_cat("system_tools", "Built-in tools", builtin_tools, "used");
    push_cat("mcp_tools", "MCP tools", mcp_tools, "used");
    push_cat(
        "memory_files",
        "Context & memory",
        ctx_files + memory + session_files,
        "used",
    );
    push_cat("messages", "Messages", prompts + responses, "used");
    push_cat(
        "free",
        "Free space",
        max_tokens.saturating_sub(total),
        "free",
    );

    let mut memory_files = Vec::new();
    for (ptr, kind_label) in [
        ("/contextFiles/items", "context"),
        ("/sessionFiles/items", "session"),
    ] {
        for item in breakdown
            .pointer(ptr)
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            let name = item.get("name").and_then(Value::as_str).unwrap_or("file");
            let path = item
                .get("uri")
                .and_then(Value::as_str)
                .and_then(|u| u.strip_prefix("file://"))
                .unwrap_or(name);
            let tokens = item.get("tokens").and_then(Value::as_u64).unwrap_or(0);
            memory_files.push(json!({
                "name": name,
                "path": path,
                "tokens": tokens,
                "type": kind_label,
            }));
        }
    }

    let threshold_pct = kiro
        .get("summarizationThreshold")
        .or_else(|| kiro.pointer("/contextUsage/summarizationThreshold"))
        .and_then(Value::as_f64);
    let mut info = json!({
        "totalTokens": total,
        "maxTokens": max_tokens,
        "percentage": pct.round(),
        "categories": categories,
        "memoryFiles": memory_files,
    });
    if prompts + responses > 0 {
        info["messageBreakdown"] = json!({
            "userMessageTokens": prompts,
            "assistantMessageTokens": responses,
        });
    }
    if let Some(tp) = threshold_pct.filter(|p| *p > 0.0) {
        info["isAutoCompactEnabled"] = json!(true);
        info["autoCompactThreshold"] = json!(((max_tokens as f64) * (tp / 100.0)).round() as u64);
    }
    let window = (pct > 0.0 && total > 0).then_some(max_tokens);
    Some((
        ContextUse {
            tokens: total,
            window,
        },
        info,
    ))
}

/// The limit that ended Antigravity's turn, if its error says one did.
fn quota_hit(error: &str, now_ms: i64) -> Option<loft_harness::LimitHit> {
    let resets_in = aere_limits::antigravity_quota_reached(error)?;
    Some(loft_harness::LimitHit {
        resets_at_ms: resets_in
            .and_then(|d| i64::try_from(d.as_millis()).ok())
            .map(|d| now_ms.saturating_add(d)),
    })
}

// Runs a CLI: never in a browser, so std's clock is fine here.
#[allow(clippy::disallowed_methods)]
fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
}

#[cfg(test)]
mod tests {
    use super::*;

    const FIXTURE: &str = include_str!("../fixtures/opencode-2.2.5-turn.jsonl");

    #[test]
    fn usage_updates_say_how_full_the_context_is() {
        let mut t = ready();
        let out = t.on_line(&update(json!({
            "sessionUpdate": "usage_update", "used": 7195, "size": 262144,
            "cost": {"amount": 0, "currency": "USD"}
        })));
        assert!(matches!(
            events(&out)[..],
            [HarnessEvent::ContextUsed(ContextUse {
                tokens: 7195,
                window: Some(262_144)
            })]
        ));
    }

    fn events(out: &[Out]) -> Vec<&HarnessEvent> {
        out.iter()
            .filter_map(|o| match o {
                Out::Event(e) => Some(e),
                _ => None,
            })
            .collect()
    }

    fn sends(out: &[Out]) -> Vec<&Value> {
        out.iter()
            .filter_map(|o| match o {
                Out::Send(v) => Some(v),
                _ => None,
            })
            .collect()
    }

    fn agentloft_mcp() -> McpServer {
        McpServer {
            name: "agentloft".into(),
            command: "/Apps/Agentloft/agentloftd".into(),
            args: vec!["mcp".into(), "--thread".into(), "T".into()],
            env: vec!["OUR_PASS".into(), "NOT_SET".into()],
        }
    }

    fn translator(resume: Option<&str>) -> Translator {
        let mut t = Translator::new(
            "OpenCode",
            "/tmp/probe".into(),
            None,
            None,
            resume.map(str::to_owned),
            vec![],
        );
        // Whose modes are known by their names.
        t.id = HarnessId::COPILOT.into();
        t
    }

    /// A translator with an open session `S` (no model/mode selectors).
    fn ready() -> Translator {
        let mut t = translator(None);
        t.initialize();
        t.on_line(
            r#"{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":1,"agentCapabilities":{}}}"#,
        );
        t.on_line(r#"{"jsonrpc":"2.0","id":2,"result":{"sessionId":"S"}}"#);
        t
    }

    fn update(u: Value) -> String {
        json!({ "jsonrpc": "2.0", "method": "session/update",
                "params": { "sessionId": "S", "update": u } })
        .to_string()
    }

    #[test]
    fn antigravity_steering_finishes_with_the_latest_prompt() {
        let mut t = ready();
        t.is_antigravity = true;
        t.start_turn("original");
        for (id, text) in [(4, "steered"), (5, "steered twice")] {
            let out = t.steer_with(text, Vec::new());
            assert!(events(&out).is_empty());
            assert_eq!(
                sends(&out)[0],
                &json!({
                    "jsonrpc": "2.0", "id": id, "method": "session/prompt",
                    "params": {"sessionId":"S", "prompt":[{"type":"text","text":text}]}
                })
            );
        }
        let fixture = include_str!("../fixtures/antigravity-1.5.14-steering.jsonl");
        let mut lines = fixture.lines();
        assert!(t.on_line(lines.next().unwrap()).is_empty());
        assert!(t.on_line(lines.next().unwrap()).is_empty());
        let out: Vec<_> = lines.flat_map(|line| t.on_line(line)).collect();
        assert!(events(&out).iter().any(|event| matches!(
                event, HarnessEvent::ItemDelta { text, .. } if text.contains("STEERED_TWICE")
        )));
        let done: Vec<_> = events(&out)
            .into_iter()
            .filter(|event| matches!(event, HarnessEvent::TurnCompleted { .. }))
            .collect();
        assert!(matches!(done.as_slice(), [HarnessEvent::TurnCompleted {
            status: TurnStatus::Completed, usage: Some(usage), ..
        }] if usage.input_tokens == 13_570 && usage.output_tokens == 1_667));
        let [
            HarnessEvent::TurnCompleted {
                usage: Some(usage), ..
            },
        ] = done[..]
        else {
            unreachable!()
        };
        // Of both answers: Antigravity counts the thinking in the output, and
        // the cache beside the input.
        let reply = Tokens {
            total: 8_911 + 21_471,
            cache_read: Some(15_145),
            cache_write: Some(0),
            new_input: Some(13_570),
            answer: Some(1_667 - 178 - 1_431),
            thinking: Some(178 + 1_431),
            ..Tokens::default()
        };
        assert_eq!(usage.reply, Some(reply));
        // It says nothing of money, nor of the whole chat.
        assert_eq!((usage.cost_usd, &usage.whole), (None, &None));
    }

    #[test]
    fn an_agent_that_counts_the_whole_chat_is_heard() {
        let mut t = ready();
        let mut turn = |updates: &[Value]| {
            t.start_turn("x");
            for u in updates {
                t.on_line(&update(u.clone()));
            }
            let id = t.active_prompt.unwrap();
            let end = json!({"jsonrpc": "2.0", "id": id, "result": {"stopReason": "end_turn"}});
            let out = t.on_line(&end.to_string());
            let ended = events(&out).into_iter().find_map(|e| match e {
                HarnessEvent::TurnCompleted { usage, .. } => Some(usage.clone()),
                _ => None,
            });
            ended.expect("the turn ends")
        };
        // Not a word: nothing to show, and no cost of nothing either.
        assert_eq!(turn(&[]), None);
        let count = json!({"sessionUpdate": "usage_update", "used": 1, "size": 10,
            "cost": {"amount": 0.5, "currency": "USD"},
            "cumulativeUsage": {"totalTokens": 30, "inputTokens": 20, "outputTokens": 10,
                "models": [{"model": "a", "usage": {"totalTokens": 9}},
                    {"model": "b", "usage": {"totalTokens": 21}}, {"model": "c"}]}});
        let usage = turn(&[count]).unwrap();
        assert_eq!((usage.reply, usage.cost_usd), (None, Some(0.5)));
        let whole = usage.whole.unwrap();
        assert_eq!(whole.cost_usd, Some(0.5));
        let tokens = whole.tokens.clone().unwrap();
        assert_eq!((tokens.total, tokens.new_input), (30, Some(20)));
        assert_eq!(
            tokens.models,
            [counts::model("b", 21), counts::model("a", 9)]
        );
        // An update that says less leaves the rest as it was.
        let less = json!({"sessionUpdate": "usage_update", "used": 2, "size": 10});
        assert_eq!(turn(&[less]).unwrap().whole, Some(whole));
        // Until the agent takes it back.
        let back = json!({"sessionUpdate": "usage_update", "used": 2, "size": 10,
            "cumulativeUsage": null});
        assert_eq!(turn(&[back]).unwrap().whole.unwrap().tokens, None);
    }

    /// Its turns are counted under that model, and it says whose plan pays.
    #[test]
    fn a_session_is_ready_with_the_model_that_was_picked() {
        let ready_with = |picked: Option<&str>| {
            let mut t = Translator::new(
                "OpenCode",
                "/tmp/probe".into(),
                picked.map(str::to_owned),
                None,
                None,
                vec![],
            );
            t.initialize();
            t.on_line(
                r#"{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":1,"agentCapabilities":{}}}"#,
            );
            let opened = json!({"jsonrpc": "2.0", "id": 2, "result": {"sessionId": "S",
                "configOptions": [{"id": "model", "category": "model", "type": "select",
                    "currentValue": "opencode/own",
                    "options": [{"value": "opencode/own"}, {"value": "opencode-go/picked"}]}]}});
            let out = t.on_value(&opened);
            let ready = events(&out).into_iter().find_map(|e| match e {
                HarnessEvent::SessionReady { model, .. } => model.clone(),
                _ => None,
            });
            (ready.expect("a model"), sends(&out).len())
        };
        assert_eq!(ready_with(None), ("opencode/own".into(), 0));
        let picked = ready_with(Some("opencode-go/picked"));
        assert_eq!(picked, ("opencode-go/picked".into(), 1));
        // One that isn't there any more.
        let gone = ready_with(Some("opencode/gone"));
        assert_eq!(gone, ("opencode/own".into(), 0));
    }

    /// It stays on the model it had, and its turns are counted under that.
    #[test]
    fn a_model_the_agent_refuses_is_not_the_one_it_is_on() {
        let mut t = ready();
        let values = ["own", "one", "two"].map(str::to_owned);
        t.model_setting = Some(Setting::ConfigOption {
            id: "model".into(),
            current: "own".into(),
            values: values.to_vec(),
        });
        let picks = |t: &mut Translator, model: &str| {
            let out = t.set_model(Some(model.into()));
            sends(&out)[0]["id"].as_u64().unwrap()
        };
        let answers = |t: &mut Translator, id: u64, agrees: bool| {
            let mut answer = json!({"jsonrpc": "2.0", "id": id});
            match agrees {
                true => answer["result"] = json!({}),
                false => answer["error"] = json!({"code": -1, "message": "no"}),
            }
            let out = t.on_value(&answer);
            let said = events(&out).into_iter().find_map(|e| match e {
                HarnessEvent::StaysOnModel { asked, now } => Some((asked.clone()?, now.clone())),
                _ => None,
            });
            let now = t.model_setting.as_ref().unwrap().current().to_owned();
            (now, said)
        };
        let id = picks(&mut t, "one");
        let own = "own".to_owned();
        let said = Some(("one".to_owned(), own.clone()));
        assert_eq!(answers(&mut t, id, false), (own, said));
        assert_eq!(t.model.as_deref(), Some("own"), "it isn't asked for again");
        // Two at once: the first is taken, the second isn't.
        let (first, second) = (picks(&mut t, "one"), picks(&mut t, "two"));
        assert_eq!(answers(&mut t, first, true), ("two".into(), None));
        let one = "one".to_owned();
        let said = Some(("two".to_owned(), one.clone()));
        assert_eq!(answers(&mut t, second, false), (one, said));
        // And the other way round.
        let (first, second) = (picks(&mut t, "two"), picks(&mut t, "own"));
        assert_eq!(answers(&mut t, first, false), ("own".into(), None));
        assert_eq!(answers(&mut t, second, true), ("own".into(), None));
        // One it doesn't have.
        let out = t.set_model(Some("three".into()));
        assert!(sends(&out).is_empty());
        let said = events(&out).into_iter().any(|e| {
            matches!(e, HarnessEvent::StaysOnModel { asked: Some(asked), now }
                if asked == "three" && now == "own")
        });
        assert!(said);
        // The pick was taken back before the answer: none is made of it.
        let id = picks(&mut t, "one");
        t.set_model(None);
        assert_eq!(answers(&mut t, id, false), ("own".into(), None));
        assert_eq!(t.model, None);
    }

    /// As OpenCode does, it answers with the model it is on, while the person
    /// has picked one more.
    #[test]
    fn the_last_of_two_models_counts_whatever_the_first_answer_says() {
        let is_on = |model: &str| {
            json!({"configOptions": [{"id": "model", "category": "model", "type": "select",
                "currentValue": model,
                "options": [{"value": "own"}, {"value": "one"}, {"value": "two"}]}]})
        };
        for answer in ["takes it", "refuses", "says it is on another"] {
            let mut t = ready();
            t.read_settings(&is_on("own"));
            let ids: Vec<_> = ["one", "two"]
                .map(|model| sends(&t.set_model(Some(model.into())))[0]["id"].clone())
                .into();
            t.on_value(&json!({"jsonrpc": "2.0", "id": ids[0], "result": is_on("one")}));
            assert_eq!(t.model_now().as_deref(), Some("two"));
            let mut last = json!({"jsonrpc": "2.0", "id": ids[1]});
            match answer {
                "takes it" => last["result"] = is_on("two"),
                "refuses" => last["error"] = json!({"code": -1, "message": "no"}),
                _ => last["result"] = is_on("one"),
            }
            let out = t.on_value(&last);
            let said = events(&out).into_iter().find_map(|e| match e {
                HarnessEvent::StaysOnModel { now, .. } => Some(now.clone()),
                _ => None,
            });
            let takes = answer == "takes it";
            assert_eq!(said.as_deref(), (!takes).then_some("one"), "{answer}");
            let now = if takes { "two" } else { "one" };
            assert_eq!(t.model_now().as_deref(), Some(now), "{answer}");
        }
    }

    /// The agent has an effort by itself, and one that was picked goes while
    /// it is asked for a model.
    #[test]
    fn an_effort_given_up_beside_a_refused_model_goes() {
        let mut t = ready();
        let option = |id: &str, current: &str, values: [&str; 2]| Setting::ConfigOption {
            id: id.into(),
            current: current.into(),
            values: values.map(str::to_owned).into(),
        };
        // (It doesn't say which model it is on.)
        t.model_setting = Some(option("model", "", ["own", "one"]));
        t.effort_setting = Some(option("effort", "high", ["default", "high"]));
        t.effort = Some("high".into());
        let id = sends(&t.set_model(Some("one".into())))[0]["id"].clone();
        assert!(t.set_effort(None).is_empty());
        let no = json!({"jsonrpc": "2.0", "id": id, "error": {"code": -1, "message": "no"}});
        let out = t.on_value(&no);
        assert_eq!(sends(&out)[0]["params"]["value"], "default");
        // The model can be asked for again.
        assert_eq!(sends(&t.set_model(Some("one".into()))).len(), 1);
    }

    /// The session begins on its own model, with the effort that was picked.
    #[test]
    fn a_refused_model_does_not_take_the_effort_with_it() {
        for refused in [true, false] {
            let mut t = ready();
            let option = |id: &str, values: [&str; 2]| Setting::ConfigOption {
                id: id.into(),
                current: values[0].into(),
                values: values.map(str::to_owned).into(),
            };
            t.model_setting = Some(option("model", ["own", "one"]));
            t.effort_setting = Some(option("effort", ["low", "high"]));
            t.set_effort(Some("high".into()));
            // (As at a start: the effort waits for the model's answer.)
            t.effort_setting = Some(option("effort", ["low", "high"]));
            let out = t.set_model(Some("one".into()));
            let id = sends(&out)[0]["id"].clone();
            let mut answer = json!({"jsonrpc": "2.0", "id": id});
            match refused {
                true => answer["error"] = json!({"code": -1, "message": "no"}),
                false => {
                    answer["result"] = json!({"configOptions": [{"id": "effort",
                        "category": "thought_level", "type": "select", "currentValue": "low",
                        "options": [{"value": "low"}, {"value": "high"}]}]});
                }
            }
            let out = t.on_value(&answer);
            let asked: Vec<_> = sends(&out)
                .iter()
                .map(|s| s["params"]["value"].clone())
                .collect();
            assert_eq!(asked, ["high"], "{refused}");
        }
    }

    #[test]
    fn kiros_late_models_still_bring_the_picked_one() {
        for in_an_answer in [false, true] {
            let mut t = Translator::new(
                "Kiro",
                "/tmp/probe".into(),
                Some("two".into()),
                None,
                None,
                vec![],
            );
            t.is_kiro = true;
            t.initialize();
            t.on_line(
                r#"{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":1,"agentCapabilities":{}}}"#,
            );
            t.on_line(r#"{"jsonrpc":"2.0","id":2,"result":{"sessionId":"S"}}"#);
            assert!(t.awaiting_models);
            assert!(sends(&t.finish_model_wait()).is_empty());
            let options = json!([{"id": "model", "category": "model", "type": "select",
            "currentValue": "auto", "options": [{"value": "auto"}, {"value": "two"}]}]);
            let list = if in_an_answer {
                t.pending.insert(9, Pending::Setting);
                json!({"jsonrpc": "2.0", "id": 9, "result": {"configOptions": options}}).to_string()
            } else {
                let list =
                    json!({"sessionUpdate": "config_option_update", "configOptions": options});
                update(list)
            };
            let out = t.on_line(&list);
            assert_eq!(sends(&out).len(), 1);
            assert_eq!(sends(&out)[0]["params"]["value"], "two");
            assert!(matches!(
                events(&out)[0],
                HarnessEvent::SessionReady { models, model: Some(model), native_session_id, .. }
                    if models.len() == 2 && model == "two" && native_session_id.is_empty()
            ));
            // Only the first time. It has yet to take that one.
            assert!(sends(&t.on_line(&list)).is_empty());
            assert_eq!(t.model_now().as_deref(), Some("two"));
        }
    }

    /// OpenCode says each token's list price, also where its Go plan pays.
    #[test]
    fn what_the_go_plan_pays_for_is_not_spent() {
        let used = |models: [&str; 2]| {
            let on = |model: &str| Setting::ConfigOption {
                id: "model".into(),
                current: model.into(),
                values: Vec::new(),
            };
            let mut t = ready();
            t.id = HarnessId::OPENCODE.into();
            t.model_setting = Some(on(models[0]));
            t.start_turn("x");
            t.on_line(&update(
                json!({"sessionUpdate": "usage_update", "used": 1, "size": 10,
                "cost": {"amount": 0.5, "currency": "USD"}}),
            ));
            // Another one was picked meanwhile.
            t.model_setting = Some(on(models[1]));
            let id = t.active_prompt.unwrap();
            let end = json!({"jsonrpc": "2.0", "id": id, "result": {"stopReason": "end_turn"}});
            let out = t.on_line(&end.to_string());
            let used = events(&out).into_iter().find_map(|e| match e {
                HarnessEvent::TurnCompleted { usage, .. } => usage.clone(),
                _ => None,
            });
            let used = used.expect("the turn says its cost");
            (used.cost_usd, used.at_rates)
        };
        let (go, balance) = ("opencode-go/glm-5.3", "opencode/glm-5.3");
        assert_eq!(used([go, go]), (Some(0.5), true));
        assert_eq!(used([go, balance]), (Some(0.5), true));
        assert_eq!(used([balance, go]), (Some(0.5), true));
        assert_eq!(used([balance, balance]), (Some(0.5), false));
    }

    #[test]
    fn steering_joins_a_prompt_that_has_not_been_sent() {
        let mut t = Translator::new("Antigravity", "/tmp/probe".into(), None, None, None, vec![]);
        t.initialize();
        t.start_turn("first message");
        assert!(t.steer_with("second message", Vec::new()).is_empty());
        t.on_line(
            r#"{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":1,"agentCapabilities":{}}}"#,
        );
        let out = t.on_line(r#"{"jsonrpc":"2.0","id":2,"result":{"sessionId":"S"}}"#);
        assert_eq!(
            sends(&out)[0]["params"]["prompt"][0]["text"],
            "first message\n\nsecond message"
        );
    }

    fn permission(id: u64, tool_call: Value) -> String {
        json!({ "jsonrpc": "2.0", "id": id, "method": "session/request_permission",
                "params": { "sessionId": "S", "toolCall": tool_call, "options": [
                    { "optionId": "once", "kind": "allow_once", "name": "Allow once" },
                    { "optionId": "always", "kind": "allow_always", "name": "Always allow" },
                    { "optionId": "reject", "kind": "reject_once", "name": "Reject" },
                ] } })
        .to_string()
    }

    #[test]
    fn offered_models_from_config_options_and_legacy_state() {
        let line = FIXTURE.lines().nth(1).unwrap();
        let v: Value = serde_json::from_str(line).unwrap();
        let models = offered_models(&v["result"]);
        assert!(models.len() >= 4, "{models:?}");
        let default: Vec<_> = models.iter().filter(|m| m.is_default).collect();
        assert_eq!(default.len(), 1);
        assert_eq!(default[0].id, "opencode/iceman-free");
        assert_eq!(default[0].group.as_deref(), Some("opencode"));
        let legacy = json!({"models": {"currentModelId": "b", "availableModels": [
            {"modelId": "a", "name": "Model A"}, {"modelId": "b", "name": "Model B"}]}});
        let models = offered_models(&legacy);
        assert_eq!(models[1].display_name, "Model B");
        assert!(models[1].is_default && !models[0].is_default);
    }

    /// Whom models come from is an agent's own words: one short line.
    #[test]
    fn models_say_whom_they_come_from() {
        let group = |id: &str, name: &str| {
            let model = loft_protocol::ModelInfo {
                id: id.into(),
                display_name: name.into(),
                ..Default::default()
            };
            group_of(&model)
        };
        assert_eq!(group("go/m", "Go / M").as_deref(), Some("Go"));
        assert_eq!(group("go/m", "Go/M").as_deref(), Some("Go"));
        assert_eq!(group("m", "Fast/Cheap"), None);
        assert_eq!(group("go/m", "a\u{202e}b\n c / M").as_deref(), Some("ab c"));
        assert_eq!(group("go/m", "\u{200b} / M"), None);
        assert_eq!(group("go/m", &format!("{} / M", "a".repeat(61))), None);
        let grouped = |name: &str| {
            let options = json!([{"name": name, "options": [{"value": "a", "name": "A"}]}]);
            let all = json!({"configOptions": [{"id": "model", "options": options}]});
            offered_models(&all).remove(0).group
        };
        assert_eq!(grouped("My\u{1b} models").as_deref(), Some("My models"));
        assert_eq!(grouped(&"a".repeat(999)).unwrap().len(), MAX_GROUP);
        assert_eq!(grouped("\n"), None);
    }

    #[test]
    fn antigravitys_session_says_the_plan() {
        let pays = |is_antigravity: bool, meta: Value| -> Vec<Option<loft_protocol::Pay>> {
            let mut t = translator(None);
            t.is_antigravity = is_antigravity;
            t.initialize();
            t.on_line(
                r#"{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":1,"agentCapabilities":{}}}"#,
            );
            let ready =
                json!({"jsonrpc": "2.0", "id": 2, "result": {"sessionId": "S", "_meta": meta}});
            let out = t.on_line(&ready.to_string());
            let all = events(&out).into_iter();
            let all = all.filter_map(|event| match event {
                HarnessEvent::Pays(pay) => Some(pay.clone()),
                _ => None,
            });
            all.collect()
        };
        let tier = json!({"antigravity": {"tier": {"id": "g1-pro-tier", "name": "Google AI Pro"}}});
        let said = pays(true, tier.clone());
        assert_eq!(said.len(), 1);
        assert_eq!(said[0].as_ref().unwrap().name, "AI Pro");
        assert_eq!(pays(true, json!({})), []);
        assert_eq!(pays(false, tier), []);
    }

    #[test]
    fn images_go_as_content_blocks_only_when_supported() {
        let image = || vec![("image/png".to_owned(), "iVBOR".to_owned())];
        // No `promptCapabilities.image`: text only, plus a notice.
        let mut t = ready();
        let out = t.start_turn_with("look", image());
        assert!(matches!(events(&out)[1], HarnessEvent::Notice { .. }));
        assert_eq!(
            sends(&out)[0]["params"]["prompt"].as_array().unwrap().len(),
            1
        );
        // Advertised: an image block after the text.
        let mut t = translator(None);
        t.initialize();
        t.on_line(r#"{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":1,"agentCapabilities":{"promptCapabilities":{"image":true}}}}"#);
        t.on_line(r#"{"jsonrpc":"2.0","id":2,"result":{"sessionId":"S"}}"#);
        let out = t.start_turn_with("look", image());
        let prompt = &sends(&out)[0]["params"]["prompt"];
        assert_eq!(
            prompt[1],
            json!({"type": "image", "mimeType": "image/png", "data": "iVBOR"})
        );
    }

    #[test]
    fn handshake_then_session_then_queued_prompt() {
        let mut t = Translator::new(
            "OpenCode",
            "/tmp/probe".into(),
            None,
            None,
            None,
            vec![agentloft_mcp()],
        );
        let init = t.initialize();
        assert_eq!(init["jsonrpc"], "2.0");
        assert_eq!(init["method"], "initialize");
        assert_eq!(init["params"]["protocolVersion"], 1);
        assert_eq!(
            init["params"]["clientCapabilities"]["fs"]["readTextFile"],
            false
        );
        assert_eq!(init["params"]["clientCapabilities"]["terminal"], false);
        // The prompt arrives before the session exists → queued.
        let out = t.start_turn("hi");
        assert!(matches!(events(&out)[..], [HarnessEvent::TurnStarted]));
        assert!(sends(&out).is_empty());

        let mut lines = FIXTURE.lines();
        let out = t.on_line(lines.next().unwrap());
        let new = sends(&out)[0];
        assert_eq!(new["method"], "session/new");
        assert_eq!(new["params"]["cwd"], "/tmp/probe");
        assert_eq!(
            new["params"]["mcpServers"][0],
            json!({ "name": "agentloft", "command": "/Apps/Agentloft/agentloftd",
                    "args": ["mcp", "--thread", "T"], "env": [] })
        );
        let out = t.on_line(lines.next().unwrap());
        let HarnessEvent::SessionReady {
            native_session_id,
            model,
            ..
        } = events(&out)[0]
        else {
            panic!("{out:?}")
        };
        assert_eq!(native_session_id, "ses_e40b386d1ffeSL1Vzm3xwq9E25");
        assert_eq!(model.as_deref(), Some("opencode/iceman-free"));
        let prompt = sends(&out)[0];
        assert_eq!(prompt["method"], "session/prompt");
        assert_eq!(prompt["id"], 3);
        assert_eq!(prompt["params"]["sessionId"], *native_session_id);
        assert_eq!(prompt["params"]["prompt"][0]["text"], "hi");
    }

    #[test]
    fn recorded_turn_replays_with_permissions() {
        let mut t = translator(None);
        t.initialize();
        let mut out = t.start_turn("x");
        let mut approvals = Vec::new();
        for line in FIXTURE.lines() {
            let produced = t.on_line(line);
            for o in &produced {
                if let Out::Event(HarnessEvent::RequestOpened {
                    native_id,
                    kind,
                    title,
                    detail,
                    options,
                    related_item,
                }) = o
                {
                    approvals.push((*kind, title.clone(), detail.clone()));
                    assert_eq!(
                        options,
                        &vec![
                            DecisionKind::AllowOnce,
                            DecisionKind::AllowSession,
                            DecisionKind::Deny,
                            DecisionKind::DenyAndStop
                        ]
                    );
                    assert!(related_item.is_some());
                    let reply = t.respond(native_id, DecisionKind::AllowOnce);
                    let v = sends(&reply)[0];
                    assert_eq!(
                        v["id"].to_string(),
                        native_id.split('#').next().unwrap(),
                        "echoes the agent's id"
                    );
                    assert_eq!(
                        v["result"],
                        json!({ "outcome": { "outcome": "selected", "optionId": "once" } })
                    );
                    out.extend(reply);
                }
            }
            out.extend(produced);
        }
        assert_eq!(approvals.len(), 2);
        assert_eq!(approvals[0].0, RequestKind::ToolApproval);
        assert_eq!(approvals[0].1, "Shell: touch acp-live.txt");
        assert_eq!(approvals[0].2["input"]["command"], "touch acp-live.txt");
        assert_eq!(approvals[1].0, RequestKind::FileChangeApproval);
        assert_eq!(approvals[1].1, "Edit: a.txt");
        assert!(
            approvals[1].2["diff"]
                .as_str()
                .unwrap()
                .contains("-hello\n+world")
        );

        let evs = events(&out);
        // Pending calls are shown once their real input is known.
        let started: Vec<(&str, ToolKind, &str)> = evs
            .iter()
            .filter_map(|e| match e {
                HarnessEvent::ItemStarted {
                    body:
                        ItemBody::ToolCall {
                            tool,
                            tool_kind,
                            title,
                            ..
                        },
                    ..
                } => Some((tool.as_str(), *tool_kind, title.as_str())),
                _ => None,
            })
            .collect();
        assert_eq!(
            started,
            vec![
                ("Shell", ToolKind::Command, "touch acp-live.txt"),
                ("Read", ToolKind::FileRead, "a.txt"),
                ("Edit", ToolKind::FileChange, "a.txt"),
            ]
        );
        let completed: Vec<(&ItemStatus, &str)> = evs
            .iter()
            .filter_map(|e| match e {
                HarnessEvent::ItemCompleted {
                    status,
                    tool_result: Some(r),
                    ..
                } => Some((status, r.output.as_str())),
                _ => None,
            })
            .collect();
        assert_eq!(completed.len(), 3);
        assert!(completed.iter().all(|(s, _)| **s == ItemStatus::Completed));
        assert!(completed.iter().any(|(_, o)| *o == "(no output)"));
        let edit = completed
            .iter()
            .find(|(_, o)| o.starts_with("Edited a.txt"))
            .unwrap();
        assert!(
            edit.1
                .contains("--- a/a.txt\n+++ b/a.txt\n@@ -1,1 +1,1 @@\n-hello\n+world")
        );
        let text = |channel: DeltaChannel| -> String {
            evs.iter()
                .filter_map(|e| match e {
                    HarnessEvent::ItemDelta {
                        channel: c, text, ..
                    } if *c == channel => Some(text.as_str()),
                    _ => None,
                })
                .collect()
        };
        assert_eq!(text(DeltaChannel::Text), "done");
        assert!(!text(DeltaChannel::Reasoning).is_empty());
        // Every started item is completed before the turn ends.
        let started_ids: Vec<&String> = evs
            .iter()
            .filter_map(|e| match e {
                HarnessEvent::ItemStarted { native_id, .. } => Some(native_id),
                _ => None,
            })
            .collect();
        for id in started_ids {
            assert!(
                evs.iter().any(|e| matches!(e, HarnessEvent::ItemCompleted { native_id, .. } if native_id == id)),
                "{id} never completed"
            );
        }
        match evs.last().unwrap() {
            HarnessEvent::TurnCompleted {
                status,
                usage,
                error,
            } => {
                assert_eq!(*status, TurnStatus::Completed);
                assert!(error.is_none());
                let u = usage.as_ref().expect("usage");
                assert_eq!(
                    (u.input_tokens, u.output_tokens, u.cache_read_tokens),
                    (7813, 74 + 209, 13312)
                );
                assert_eq!(u.cost_usd, Some(0.0));
                // OpenCode counts the thinking beside the answer.
                let reply = Tokens {
                    total: 21_408,
                    cache_read: Some(13_312),
                    new_input: Some(7_813),
                    answer: Some(74),
                    thinking: Some(209),
                    ..Tokens::default()
                };
                assert_eq!(u.reply.as_ref(), Some(&reply));
                // It has no count of the whole chat, only its cost.
                let whole = u.whole.as_ref().unwrap();
                assert_eq!((&whole.tokens, whole.cost_usd), (&None, Some(0.0)));
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn kiro_streams_a_turn_with_models_and_approval() {
        let mut t = Translator::new("Kiro", "/tmp/probe".into(), None, None, None, vec![]);
        t.initialize();
        t.start_turn("Run /bin/pwd, then say ACP ready.");
        let fixture = include_str!("../fixtures/kiro-3.6.0-turn.jsonl");
        let mut lines = fixture.lines();
        let init = t.on_line(lines.next().unwrap());
        assert_eq!(sends(&init)[0]["method"], "session/new");
        let ready = t.on_line(lines.next().unwrap());
        assert!(matches!(
            events(&ready)[0],
            HarnessEvent::SessionReady { models, model: Some(model), .. }
                if model == "auto" && models.iter().any(|m| m.id == "claude-haiku-4.5")
        ));
        assert_eq!(sends(&ready)[0]["method"], "session/prompt");

        t.on_line(lines.next().unwrap()); // pending tool call
        let approval = t.on_line(lines.next().unwrap());
        let request = events(&approval).into_iter().find_map(|e| match e {
            HarnessEvent::RequestOpened {
                native_id,
                title,
                options,
                ..
            } if title == "Shell: /bin/pwd" && options.contains(&DecisionKind::AllowOnce) => {
                Some(native_id)
            }
            _ => None,
        });
        let reply = t.respond(request.expect("shell approval"), DecisionKind::AllowOnce);
        assert_eq!(sends(&reply)[0]["result"]["outcome"]["optionId"], "accept");
        let out: Vec<_> = lines.flat_map(|line| t.on_line(line)).collect();
        assert!(events(&out).iter().any(|event| matches!(
            event, HarnessEvent::ItemDelta { text, .. } if text == "ACP ready."
        )));
        assert!(matches!(
            events(&out).last(),
            Some(HarnessEvent::TurnCompleted {
                status: TurnStatus::Completed,
                ..
            })
        ));
    }

    #[test]
    fn kiro_waits_for_late_model_options_before_sending_a_prompt() {
        let mut t = Translator::new(
            "Kiro",
            "/tmp/probe".into(),
            Some("claude-haiku-4.5".into()),
            None,
            None,
            vec![],
        );
        t.is_kiro = true;
        t.initialize();
        t.start_turn("Hello");
        let fixture = include_str!("../fixtures/kiro-3.6.0-turn.jsonl");
        let mut lines = fixture.lines();
        t.on_line(lines.next().unwrap());
        let mut opened: Value = serde_json::from_str(lines.next().unwrap()).unwrap();
        let options = opened["result"]["configOptions"].take();
        assert!(t.on_value(&opened).is_empty());
        assert!(t.awaiting_models);

        let out = t.on_line(&update(json!({
            "sessionUpdate": "config_option_update",
            "configOptions": options
        })));
        assert!(!t.awaiting_models);
        assert_eq!(sends(&out).len(), 1);
        assert_eq!(sends(&out)[0]["method"], "session/set_config_option");
        assert_eq!(sends(&out)[0]["params"]["value"], "claude-haiku-4.5");
        let out = t.on_line(r#"{"jsonrpc":"2.0","id":3,"result":{}}"#);
        assert_eq!(sends(&out)[0]["method"], "session/prompt");
    }

    #[test]
    fn a_servers_variables_go_to_the_agent_and_not_to_the_log() {
        for resume in [None, Some("before")] {
            let mut t = translator(resume);
            t.mcp_servers = vec![agentloft_mcp()];
            t.env = std::sync::Arc::new(HashMap::from([
                ("OUR_PASS".to_owned(), "worth-hiding".to_owned()),
                ("ANOTHER".to_owned(), "not-its-business".to_owned()),
            ]));
            t.initialize();
            let out = t.on_line(
                r#"{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":1,"agentCapabilities":{"loadSession":true}}}"#,
            );
            let opened = sends(&out)[0].clone();
            assert_eq!(
                opened["params"]["mcpServers"][0]["env"],
                json!([{ "name": "OUR_PASS", "value": "worth-hiding" }]),
                "{opened}"
            );
            let sent = opened.to_string();
            assert!(!sent.contains("not-its-business"));
            let logged = t.for_log(&sent).into_owned();
            assert!(!logged.contains("worth-hiding"), "{logged}");
            assert!(logged.contains("[OUR_PASS]"), "{logged}");
        }
    }

    #[test]
    fn kiro_mcp_identity_names_the_call_on_the_card() {
        let fixture = include_str!("../fixtures/kiro-3.6.0-mcp.jsonl");
        let mut lines = fixture.lines();
        let call = lines.next().unwrap();
        let request = lines.next().unwrap();
        let asked = |is_kiro: bool, request: &str| {
            let mut t = ready();
            t.is_kiro = is_kiro;
            t.mcp_servers = vec![agentloft_mcp()];
            t.start_turn("List threads");
            t.on_line(call);
            let out = t.on_line(request);
            assert!(sends(&out).is_empty(), "{out:?}");
            let (name, title, _) = card(&out);
            (t, name, title)
        };
        let (mut t, name, title) = asked(true, request);
        assert_eq!(title, "MCP: agentloft · list_threads");
        let out = t.respond(&name, DecisionKind::AllowOnce);
        assert_eq!(
            sends(&out)[0]["result"]["outcome"],
            json!({"outcome": "selected", "optionId": "accept"})
        );
        let out = t.on_line(lines.next().unwrap());
        assert!(events(&out).iter().any(|event| matches!(
            event,
            HarnessEvent::ItemCompleted {
                body: Some(ItemBody::ToolCall { tool, tool_kind: ToolKind::Mcp, .. }),
                status: ItemStatus::Completed,
                ..
            } if tool == "mcp__agentloft__list_threads"
        )));
        // The card names the server Kiro says it is, not the title's.
        let other = request.replace(r#""serverName":"agentloft""#, r#""serverName":"files""#);
        assert_eq!(asked(true, &other).2, "MCP: files · list_threads");
        // Only Kiro speaks like that.
        assert_eq!(asked(false, request).2, "Other: @agentloft/list_threads");
    }

    #[test]
    fn kiro_mcp_without_permission_request_normalizes_tool_name() {
        // In Full Access (`allow-all`) or when already allowed, Kiro skips
        // `session/request_permission` and only sends `tool_call` +
        // `tool_call_update` with `@<server>/<tool>` and `_meta.kiro.serverName`.
        let mut t = ready();
        t.is_kiro = true;
        t.mcp_servers = vec![agentloft_mcp()];
        t.start_turn("Spawn threads");
        let out = t.on_line(&update(json!({
            "sessionUpdate": "tool_call",
            "toolCallId": "spawn-1",
            "title": "@agentloft/spawn_thread",
            "kind": "other",
            "status": "pending",
            "rawInput": {"title": "Child", "prompt": "hi"},
            "_meta": {"kiro": {"serverName": "agentloft", "toolOrigin": "default"}}
        })));
        assert!(events(&out).is_empty());
        let out = t.on_line(&update(json!({
            "sessionUpdate": "tool_call_update",
            "toolCallId": "spawn-1",
            "status": "completed",
            "title": "@agentloft/spawn_thread",
            "rawInput": {"title": "Child", "prompt": "hi"},
            "content": [{"type": "content", "content": {"type": "text", "text": "{\"thread_id\":\"t2\"}"}}],
            "_meta": {"kiro": {"serverName": "agentloft", "toolOrigin": "default"}}
        })));
        assert!(events(&out).iter().any(|event| matches!(
            event,
            HarnessEvent::ItemStarted {
                body: ItemBody::ToolCall { tool, tool_kind: ToolKind::Mcp, .. }, ..
            } if tool == "mcp__agentloft__spawn_thread"
        )));
        assert!(events(&out).iter().any(|event| matches!(
            event,
            HarnessEvent::ItemCompleted {
                body: Some(ItemBody::ToolCall { tool, tool_kind: ToolKind::Mcp, .. }),
                status: ItemStatus::Completed,
                ..
            } if tool == "mcp__agentloft__spawn_thread"
        )));
    }

    #[test]
    fn load_suppresses_history_replay() {
        let mut t = translator(Some("ses_old"));
        t.initialize();
        let out =
            t.on_line(r#"{"jsonrpc":"2.0","id":1,"result":{"agentCapabilities":{"loadSession":true,"sessionCapabilities":{"resume":{}}}}}"#);
        let load = sends(&out)[0];
        assert_eq!(load["method"], "session/load");
        assert_eq!(load["params"]["sessionId"], "ses_old");
        assert_eq!(load["params"]["mcpServers"], json!([]));
        // History replay before the response is not re-emitted.
        for u in [
            json!({"sessionUpdate":"user_message_chunk","content":{"type":"text","text":"old"}}),
            json!({"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"old"}}),
            json!({"sessionUpdate":"tool_call","toolCallId":"t0","title":"x","kind":"execute","status":"completed"}),
        ] {
            let line = json!({"jsonrpc":"2.0","method":"session/update",
                              "params":{"sessionId":"ses_old","update":u}})
            .to_string();
            assert!(t.on_line(&line).is_empty());
        }
        let out = t.on_line(r#"{"jsonrpc":"2.0","id":2,"result":{}}"#);
        assert!(matches!(
            events(&out)[0],
            HarnessEvent::SessionReady { native_session_id, .. } if native_session_id == "ses_old"
        ));
        // Live updates flow again.
        let out = t.on_line(
            &json!({"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"ses_old",
                    "update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"new"}}}})
            .to_string(),
        );
        assert_eq!(events(&out).len(), 2);
    }

    #[test]
    fn a_session_it_cannot_go_on_with_is_said_to_be_lost() {
        let answer = |error: Value| {
            // Only `sessionCapabilities.resume`.
            let mut t = translator(Some("ses_old"));
            t.initialize();
            let out = t.on_line(
                r#"{"jsonrpc":"2.0","id":1,"result":{"agentCapabilities":{"sessionCapabilities":{"resume":{}}}}}"#,
            );
            assert_eq!(sends(&out)[0]["method"], "session/resume");
            let line = json!({ "jsonrpc": "2.0", "id": 2, "error": error });
            let out = t.on_line(&line.to_string());
            (t, out)
        };
        // Signed out it still has it.
        let signed_out = json!({ "code": AUTH_REQUIRED, "message": "Authentication required" });
        let (t, out) = answer(signed_out);
        let is_lost = |e: &&HarnessEvent| matches!(e, HarnessEvent::LostChat { .. });
        assert!(!events(&out).iter().any(is_lost));
        assert!(t.startup_failed());
        // Lost: nothing else is begun by itself.
        let out = answer(json!({ "code": -32002, "message": "Resource not found" })).1;
        let [Out::Event(HarnessEvent::LostChat { why, .. })] = &out[..] else {
            panic!("{out:?}")
        };
        assert_eq!(why, "doesn't have this chat any more");

        // It has no way to go on with any.
        let mut t = translator(Some("ses_old"));
        t.initialize();
        let out = t.on_line(r#"{"jsonrpc":"2.0","id":1,"result":{"agentCapabilities":{}}}"#);
        assert!(matches!(
            events(&out)[..],
            [HarnessEvent::CannotResume, HarnessEvent::LostChat { .. }]
        ));
        assert!(sends(&out).is_empty());
    }

    /// `t1` went on as the turn ended, and `status` was heard of it since.
    fn left_running(t: &mut Translator, status: &str) -> Vec<Out> {
        t.on_line(&update(json!({"sessionUpdate": "tool_call_update",
            "toolCallId": "t1", "status": status})))
    }

    #[test]
    fn a_call_that_outlives_its_turn_keeps_the_agent() {
        let mut t = ready();
        t.start_turn("serve it");
        for id in ["t1", "t2", "t3"] {
            t.on_line(&update(
                json!({"sessionUpdate": "tool_call", "toolCallId": id,
                "title": "npm start", "kind": "execute", "status": "in_progress"}),
            ));
        }
        t.on_line(&update(json!({"sessionUpdate": "tool_call_update",
            "toolCallId": "t2", "status": "completed"})));
        let ended = r#"{"jsonrpc":"2.0","id":3,"result":{"stopReason":"end_turn"}}"#;
        let out = t.on_line(ended);
        assert!(
            events(&out)
                .iter()
                .any(|e| matches!(e, HarnessEvent::Holds(true)))
        );
        // It is closed in the thread already: no second row for it.
        assert!(left_running(&mut t, "in_progress").is_empty());
        // Nor when it asks for something.
        let ask =
            json!({"toolCallId": "t1", "kind": "execute", "rawInput": {"command": "npm start"}});
        let out = t.on_line(&permission(9, ask));
        let (name, title, ..) = card(&out);
        assert_eq!(title, "Shell: npm start");
        let row = |e: &&HarnessEvent| matches!(e, HarnessEvent::ItemStarted { .. });
        assert!(!events(&out).iter().any(row), "{out:?}");
        t.respond(&name, DecisionKind::AllowOnce);
        // One of the two is over, then the other, each in its way.
        assert!(left_running(&mut t, "failed").is_empty());
        let out = t.on_line(&update(json!({"sessionUpdate": "tool_call_update",
            "toolCallId": "t3", "status": "completed"})));
        assert!(matches!(events(&out)[..], [HarnessEvent::Holds(false)]));

        // Another call by the id of one left running is shown.
        t.start_turn("serve it again");
        let call = json!({"sessionUpdate": "tool_call", "toolCallId": "t1",
            "title": "npm start", "kind": "execute", "status": "in_progress"});
        t.on_line(&update(call.clone()));
        t.on_line(r#"{"jsonrpc":"2.0","id":4,"result":{"stopReason":"end_turn"}}"#);
        t.start_turn("and again");
        let out = t.on_line(&update(call));
        assert!(matches!(
            events(&out)[..],
            [
                HarnessEvent::Holds(false),
                HarnessEvent::ItemStarted { .. },
                ..
            ]
        ));

        // One the person stopped with its turn isn't waited for.
        let mut t = ready();
        t.start_turn("serve it");
        t.on_line(&update(
            json!({"sessionUpdate": "tool_call", "toolCallId": "t1",
            "title": "npm start", "kind": "execute", "status": "in_progress"}),
        ));
        t.interrupt();
        let out = t.on_line(r#"{"jsonrpc":"2.0","id":3,"result":{"stopReason":"cancelled"}}"#);
        assert!(
            !events(&out)
                .iter()
                .any(|e| matches!(e, HarnessEvent::Holds(_)))
        );
    }

    #[test]
    fn the_agents_own_title_is_passed_on() {
        for kiro in [false, true] {
            let mut t = ready();
            t.is_kiro = kiro;
            let titled = |title: Value| {
                update(json!({"sessionUpdate": "session_info_update", "title": title}))
            };
            let out = t.on_line(&titled(json!("Fix the login")));
            assert!(matches!(&events(&out)[..], [HarnessEvent::Title(n)] if n == "Fix the login"));
            assert!(t.on_line(&titled(json!(" "))).is_empty());
            assert!(t.on_line(&titled(Value::Null)).is_empty());
            // Also as its history is played back to a new process.
            t.replaying = true;
            let out = t.on_line(&titled(json!("Fix the login")));
            assert!(matches!(&events(&out)[..], [HarnessEvent::Title(_)]));
        }
    }

    /// An agent with `_session/steering`, its first prompt (request 3) out.
    fn steerable() -> Translator {
        let mut t = translator(None);
        t.initialize();
        t.on_line(r#"{"jsonrpc":"2.0","id":1,"result":{"agentCapabilities":{"loadSession":true},"_meta":{"steering":{"supported":true}}}}"#);
        t.on_line(r#"{"jsonrpc":"2.0","id":2,"result":{"sessionId":"S"}}"#);
        t.start_turn("first");
        t
    }

    fn answer(id: u64, result: Value) -> String {
        json!({"jsonrpc": "2.0", "id": id, "result": result}).to_string()
    }

    #[test]
    fn a_message_goes_into_the_running_turn() {
        let mut t = steerable();
        let out = t.steer_with("also this", vec![]);
        assert!(events(&out).is_empty());
        assert_eq!(
            sends(&out),
            [
                &json!({"jsonrpc": "2.0", "id": 4, "method": "_session/steering", "params": {
                "sessionId": "S", "prompt": [{"type": "text", "text": "also this"}],
                "_meta": {"steering": {"idleBehavior": "promptRequired"}}}})
            ]
        );
        assert!(
            t.on_line(&answer(4, json!({"outcome": "injected"})))
                .is_empty()
        );
        let out = t.on_line(&answer(3, json!({"stopReason": "end_turn"})));
        assert!(sends(&out).is_empty(), "nothing is left to send");
    }

    /// The prompt that `out` sends, if it starts a turn with one.
    fn next_prompt(out: &[Out]) -> Option<String> {
        let begins = matches!(events(out).last(), Some(HarnessEvent::TurnStarted));
        let sent = sends(out);
        let prompt = sent.iter().find(|v| v["method"] == "session/prompt")?;
        begins.then(|| {
            prompt["params"]["prompt"][0]["text"]
                .as_str()
                .unwrap()
                .to_owned()
        })
    }

    #[test]
    fn a_message_the_turn_did_not_take_is_the_next_prompt() {
        // Refused, or an answer nobody knows: they wait for the turn's end.
        let mut t = steerable();
        t.steer_with("one", vec![]);
        t.steer_with("two", vec![]);
        let refused = r#"{"jsonrpc":"2.0","id":4,"error":{"code":-32601,"message":"no"}}"#;
        assert!(t.on_line(refused).is_empty());
        assert!(
            t.on_line(&answer(5, json!({"outcome": "later"})))
                .is_empty()
        );
        let out = t.on_line(&answer(3, json!({"stopReason": "end_turn"})));
        assert_eq!(next_prompt(&out).as_deref(), Some("one\n\ntwo"));

        // The turn ended before the agent looked: it is sent right away.
        let mut t = steerable();
        t.steer_with("one", vec![]);
        let out = t.on_line(&answer(3, json!({"stopReason": "end_turn"})));
        assert!(sends(&out).is_empty());
        let out = t.on_line(&answer(4, json!({"outcome": "promptRequired"})));
        assert_eq!(next_prompt(&out).as_deref(), Some("one"));

        // An agent that doesn't offer it isn't asked.
        let mut t = ready();
        t.start_turn("first");
        assert!(t.steer_with("one", vec![]).is_empty());
        let out = t.on_line(&answer(3, json!({"stopReason": "end_turn"})));
        assert_eq!(next_prompt(&out).as_deref(), Some("one"));
    }

    #[test]
    fn stopping_the_turn_starts_nothing_with_what_it_did_not_take() {
        let mut t = steerable();
        t.steer_with("refused", vec![]);
        t.steer_with("unanswered", vec![]);
        t.on_line(&answer(4, json!({"outcome": "later"})));
        t.interrupt();
        // Asked after the stop: not even offered to the turn.
        assert!(t.steer_with("late", vec![]).is_empty());
        let out = t.on_line(&answer(3, json!({"stopReason": "cancelled"})));
        assert!(sends(&out).is_empty());
        let told = [
            "Not sent: refused",
            "Not sent: late",
            "The agent may not have read: unanswered",
        ];
        assert_eq!(notices(&out), told);
        let out = t.on_line(&answer(5, json!({"outcome": "promptRequired"})));
        assert!(out.is_empty());

        // An agent that calls a stopped turn done, and a turn that failed.
        for (stop, end) in [
            (true, json!({"result": {"stopReason": "end_turn"}})),
            (false, json!({"error": {"code": 1, "message": "no"}})),
        ] {
            let mut t = steerable();
            t.steer_with("refused", vec![]);
            t.on_line(&answer(4, json!({"outcome": "later"})));
            if stop {
                t.interrupt();
            }
            let mut end = end;
            end["id"] = json!(3);
            let out = t.on_line(&end.to_string());
            assert!(sends(&out).is_empty(), "{out:?}");
            assert_eq!(notices(&out), ["Not sent: refused"]);
        }
    }

    fn notices(out: &[Out]) -> Vec<String> {
        events(out)
            .into_iter()
            .filter_map(|e| match e {
                HarnessEvent::Notice { text, .. } => Some(text.clone()),
                _ => None,
            })
            .collect()
    }

    /// A message the turn didn't take and one the thread had waiting: two
    /// prompts, and a turn for each.
    #[test]
    fn a_waiting_message_gets_a_turn_after_the_one_not_taken() {
        let untaken = || {
            let mut t = steerable();
            t.steer_with("steered", vec![]);
            t.on_line(&answer(4, json!({"outcome": "later"})));
            let out = t.on_line(&answer(3, json!({"stopReason": "end_turn"})));
            assert_eq!(next_prompt(&out).as_deref(), Some("steered"));
            assert!(sends(&t.start_turn("waiting")).is_empty());
            t
        };
        let mut t = untaken();
        let out = t.on_line(&answer(5, json!({"stopReason": "end_turn"})));
        assert_eq!(next_prompt(&out).as_deref(), Some("waiting"));
        // Stopped instead: neither goes on.
        let mut t = untaken();
        t.interrupt();
        let out = t.on_line(&answer(5, json!({"stopReason": "cancelled"})));
        assert!(sends(&out).is_empty());
        assert_eq!(notices(&out), ["Not sent: waiting"]);

        // While the agent still takes a setting: a turn has begun all the
        // same, and stopping it drops what waits.
        for stop in [false, true] {
            let mut t = untaken();
            t.settings_in_flight = 1;
            t.pending.insert(99, Pending::Setting);
            let out = t.on_line(&answer(5, json!({"stopReason": "end_turn"})));
            assert!(sends(&out).is_empty());
            assert!(matches!(
                events(&out).last(),
                Some(HarnessEvent::TurnStarted)
            ));
            if stop {
                t.queued.push_back(("another".into(), vec![]));
                let out = t.interrupt();
                assert!(matches!(
                    events(&out)[..],
                    [
                        HarnessEvent::Unsent,
                        HarnessEvent::TurnCompleted {
                            status: TurnStatus::Interrupted,
                            ..
                        },
                        ..
                    ]
                ));
                assert_eq!(notices(&out), ["Not sent: another"]);
            }
            let out = t.on_line(&answer(99, json!({})));
            assert_eq!(sends(&out).len(), usize::from(!stop));
        }
    }

    #[test]
    fn pictures_go_with_a_message_for_the_running_turn() {
        let picture = || vec![("image/png".to_owned(), "AAAA".to_owned())];
        let sent = |out: &[Out]| sends(out)[0]["params"]["prompt"].clone();
        for takes in [true, false] {
            let mut t = translator(None);
            t.initialize();
            t.on_line(
                &json!({"jsonrpc": "2.0", "id": 1, "result": {
                    "agentCapabilities": {"promptCapabilities": {"image": takes}},
                    "_meta": {"steering": {"supported": true}}}})
                .to_string(),
            );
            t.on_line(r#"{"jsonrpc":"2.0","id":2,"result":{"sessionId":"S"}}"#);
            t.start_turn("first");
            let blocks = if takes { 2 } else { 1 };
            let out = t.steer_with("look", picture());
            assert_eq!(sent(&out).as_array().unwrap().len(), blocks);
            t.steer_with("and this", picture());
            // Not taken: they go with the next prompt.
            t.on_line(&answer(4, json!({"outcome": "later"})));
            t.on_line(&answer(5, json!({"outcome": "later"})));
            let out = t.on_line(&answer(3, json!({"stopReason": "end_turn"})));
            let blocks = if takes { 3 } else { 1 };
            assert_eq!(sent(&out).as_array().unwrap().len(), blocks);
        }
    }

    #[test]
    fn an_agent_that_can_pick_up_a_conversation_is_not_said_not_to() {
        for (can, capabilities) in [
            (true, json!({"loadSession": true})),
            (true, json!({"sessionCapabilities": {"resume": {}}})),
            (false, json!({})),
        ] {
            let mut t = translator(None);
            t.initialize();
            let hello = json!({"agentCapabilities": capabilities});
            let out = t.on_line(&answer(1, hello));
            let said = events(&out)
                .iter()
                .any(|e| matches!(e, HarnessEvent::CannotResume));
            assert_eq!(said, !can);
        }
    }

    /// Copilot's modes are addresses; the ids are those of 1.0.129.
    #[test]
    fn modes_named_by_an_address_are_found() {
        let at =
            |name: &str| format!("https://agentclientprotocol.com/protocol/session-modes#{name}");
        let listed = ["agent", "plan", "autopilot"].map(|m| json!({"id": at(m), "name": m}));
        let modes = offered_modes(
            &json!({"modes": {"currentModeId": at("agent"), "availableModes": listed}}),
            HarnessId::COPILOT,
        );
        let of = |mode| fitting(&modes, mode).and_then(|m| m.id.clone());
        assert_eq!(of(PermissionMode::ReadOnly), Some(at("plan")));
        // Never the one that asks nothing.
        for mode in [
            PermissionMode::AskAll,
            PermissionMode::AcceptEdits,
            PermissionMode::Auto,
            PermissionMode::FullAccess,
        ] {
            assert_eq!(of(mode), Some(at("agent")));
        }
        assert_eq!(unpicked(&modes), None, "it stays as it starts");
    }

    #[test]
    fn cancel_answers_open_permissions() {
        let mut t = ready();
        let out = t.start_turn("go");
        assert_eq!(sends(&out)[0]["method"], "session/prompt");
        let out = t.on_line(&permission(
            0,
            json!({"toolCallId":"c1","name":"shell","title":"sleep 30","kind":"execute",
                   "status":"pending","rawInput":{"command":"sleep 30"}}),
        ));
        assert!(
            matches!(events(&out)[..], [HarnessEvent::ItemStarted { .. }, HarnessEvent::RequestOpened { native_id, .. }] if native_id == "0#1")
        );
        let out = t.interrupt();
        let s = sends(&out);
        assert_eq!(s[0]["method"], "session/cancel");
        assert!(s[0].get("id").is_none(), "a notification");
        assert_eq!(s[0]["params"]["sessionId"], "S");
        assert_eq!(s[1]["id"], 0);
        assert_eq!(s[1]["result"]["outcome"]["outcome"], "cancelled");
        assert!(
            matches!(events(&out)[0], HarnessEvent::RequestResolved { native_id } if native_id == "0#1")
        );
        t.on_line(&update(
            json!({"sessionUpdate":"tool_call_update","toolCallId":"c1","status":"failed"}),
        ));
        let out = t.on_line(r#"{"jsonrpc":"2.0","id":3,"result":{"stopReason":"cancelled"}}"#);
        assert!(matches!(
            events(&out).last().unwrap(),
            HarnessEvent::TurnCompleted {
                status: TurnStatus::Interrupted,
                ..
            }
        ));
    }

    #[test]
    fn deny_and_stop_rejects_then_cancels() {
        let mut t = ready();
        t.start_turn("go");
        t.on_line(&permission(
            7,
            json!({"toolCallId":"c1","title":"rm -rf x","kind":"execute","rawInput":{"command":"rm -rf x"}}),
        ));
        let out = t.respond("7#1", DecisionKind::DenyAndStop);
        let s = sends(&out);
        assert_eq!(s[0]["id"], 7);
        assert_eq!(
            s[0]["result"]["outcome"],
            json!({"outcome":"selected","optionId":"reject"})
        );
        assert_eq!(s[1]["method"], "session/cancel");
        // A plain deny keeps the turn going.
        t.on_line(&permission(
            8,
            json!({"toolCallId":"c2","title":"ls","kind":"execute"}),
        ));
        let out = t.respond("8#2", DecisionKind::Deny);
        assert_eq!(sends(&out).len(), 1);
    }

    #[test]
    fn stop_reasons_map_to_turn_status() {
        let limit = Some("The agent hit its limit for one turn.");
        for (reason, expect, why) in [
            ("end_turn", TurnStatus::Completed, None),
            ("cancelled", TurnStatus::Interrupted, None),
            ("refusal", TurnStatus::Failed, Some("The agent declined.")),
            ("max_tokens", TurnStatus::Failed, limit),
            ("max_turn_requests", TurnStatus::Failed, limit),
            ("something_new", TurnStatus::Completed, None),
        ] {
            let mut t = ready();
            t.start_turn("go");
            let out = t.on_line(
                &json!({"jsonrpc":"2.0","id":3,"result":{"stopReason":reason}}).to_string(),
            );
            let HarnessEvent::TurnCompleted { status, error, .. } = events(&out).last().unwrap()
            else {
                panic!()
            };
            assert_eq!((*status, error.as_deref()), (expect, why), "{reason}");
        }
        // A JSON-RPC error fails the turn.
        let mut t = ready();
        t.start_turn("go");
        let out = t.on_line(r#"{"jsonrpc":"2.0","id":3,"error":{"code":-32603,"message":"boom"}}"#);
        assert!(matches!(
            events(&out).last().unwrap(),
            HarnessEvent::TurnCompleted { status: TurnStatus::Failed, error: Some(e), .. } if e == "OpenCode: boom"
        ));
    }

    /// Its own error is all Antigravity gives; another agent's, or another
    /// error, is no limit.
    #[test]
    fn a_turn_antigravitys_quota_ends_says_so() {
        let quota = "Individual quota reached. Please upgrade your subscription to increase your limits. Resets in 1h56m59s.";
        let hit = quota_hit(quota, 1_000).unwrap();
        assert_eq!(hit.resets_at_ms, Some(1_000 + 7_019_000));
        assert_eq!(
            quota_hit("Quota reached.", 1_000).unwrap().resets_at_ms,
            None
        );
        let ended = |antigravity: bool, message: &str| {
            let mut t = ready();
            t.is_antigravity = antigravity;
            let prompt = t.start_turn("hi");
            let error = json!({"jsonrpc": "2.0", "id": sends(&prompt)[0]["id"], "error": {"code": -32603, "message": message}});
            let out = t.on_line(&error.to_string());
            let events = events(&out);
            assert!(matches!(
                events.last(),
                Some(HarnessEvent::TurnCompleted {
                    status: TurnStatus::Failed,
                    ..
                })
            ));
            events
                .iter()
                .any(|e| matches!(e, HarnessEvent::LimitReached(_)))
        };
        assert!(ended(true, quota));
        assert!(!ended(true, "boom"));
        assert!(!ended(false, quota));
    }

    /// The one card in `out`: its name, title and detail.
    fn card(out: &[Out]) -> (String, String, Value) {
        let cards: Vec<_> = events(out)
            .into_iter()
            .filter_map(|e| match e {
                HarnessEvent::RequestOpened {
                    native_id,
                    title,
                    detail,
                    ..
                } => Some((native_id.clone(), title.clone(), detail.clone())),
                _ => None,
            })
            .collect();
        assert_eq!(cards.len(), 1, "{out:?}");
        cards.into_iter().next().unwrap()
    }

    /// Whatever a step is called, and whichever agent asks, the answer is the
    /// person's.
    #[test]
    fn every_step_an_agent_asks_about_waits_for_the_person() {
        let names = [
            "agentloft_list_threads",
            "mcp__agentloft__read_thread",
            "browser_open (agentloft MCP Server)",
            "mcp_agentloft_spawn_thread",
            "@agentloft/list_threads",
            "mcp__github__create_issue",
            "Read",
            "",
        ];
        let kinds = [
            "other", "read", "search", "think", "fetch", "edit", "execute", "new",
        ];
        let agents = [(false, false), (true, false), (false, true)];
        let modes = [
            None,
            Some(PermissionMode::ReadOnly),
            Some(PermissionMode::AskAll),
            Some(PermissionMode::AcceptEdits),
            Some(PermissionMode::Auto),
            Some(PermissionMode::FullAccess),
        ];
        for ((kiro, antigravity), mode) in agents.iter().flat_map(|a| modes.map(|m| (*a, m))) {
            let mut t = ready();
            t.mode = mode;
            t.is_kiro = kiro;
            t.is_antigravity = antigravity;
            t.mcp_servers = vec![agentloft_mcp()];
            t.start_turn("go");
            let mut n = 0;
            for name in names {
                for kind in kinds {
                    let command = json!({"command": "touch x"});
                    let ours = json!({"kiro": {"serverName": "agentloft"}});
                    for (meta, input) in [
                        (json!({}), command.clone()),
                        (ours, command),
                        (json!({}), json!({"to": "x"})),
                    ] {
                        n += 1;
                        // Announced under one name and asked about by it.
                        let call = json!({"toolCallId": format!("c{n}"), "name": name, "title": name,
                            "kind": kind, "rawInput": input, "_meta": meta});
                        let mut announced = call.clone();
                        announced["sessionUpdate"] = json!("tool_call");
                        assert!(sends(&t.on_line(&update(announced))).is_empty());
                        let out = t.on_line(&permission(n, call));
                        assert!(sends(&out).is_empty(), "{name} {kind}: {out:?}");
                        let (id, title, detail) = card(&out);
                        for (key, value) in input.as_object().unwrap() {
                            assert_eq!(detail["input"][key], *value, "{name} {kind}");
                        }
                        if input.get("command").is_some() && detail["tool"] == "Shell" {
                            assert_eq!(title, "Shell: touch x", "{name} {kind}");
                        }
                        let out = t.respond(&id, DecisionKind::Deny);
                        assert_eq!(sends(&out)[0]["id"], n);
                        assert_eq!(sends(&out)[0]["result"]["outcome"]["optionId"], "reject");
                        assert!(t.respond(&id, DecisionKind::AllowOnce).is_empty());
                    }
                }
            }
        }
    }

    #[test]
    fn a_request_that_says_nothing_is_refused() {
        let mut t = ready();
        t.start_turn("go");
        let blank = json!({"kind": "execute", "title": " ", "content": [],
            "rawInput": {"command": "", "cwd": t.cwd}, "locations": [{"path": t.cwd}]});
        for (n, mut call) in [json!({}), blank].into_iter().enumerate() {
            call["toolCallId"] = json!(format!("c{n}"));
            let out = t.on_line(&permission(n as u64, call));
            let outcome = &sends(&out)[0]["result"]["outcome"];
            assert_eq!(outcome["outcome"], "selected");
            assert_eq!(outcome["optionId"], "reject");
            let events = events(&out);
            let notice = |e: &&HarnessEvent| matches!(e, HarnessEvent::Notice { .. });
            assert!(events.iter().any(notice), "{events:?}");
            let asked = |e: &&HarnessEvent| matches!(e, HarnessEvent::RequestOpened { .. });
            assert!(!events.iter().any(asked), "{events:?}");
        }
        // One that went on after its turn is known by its number.
        let step = json!({"toolCallId": "bg", "kind": "execute", "title": "Serve",
            "rawInput": {"command": "make serve"}});
        let mut tool = ToolState {
            started: true,
            ..Default::default()
        };
        tool.merge(&step);
        t.background_tools.insert("bg".into(), tool);
        let out = t.on_line(&permission(9, json!({"toolCallId": "bg"})));
        assert_eq!(card(&out).1, "Shell: make serve");
        let again = |e: &&HarnessEvent| matches!(e, HarnessEvent::ItemStarted { .. });
        assert!(!events(&out).iter().any(again), "{out:?}");
        t.retired_tools.insert("old".into());
        let out = t.on_line(&permission(
            10,
            json!({"toolCallId": "old", "kind": "execute", "rawInput": {"command": "ls"}}),
        ));
        assert_eq!(card(&out).1, "Shell: ls");
        assert!(!events(&out).iter().any(again), "{out:?}");
    }

    /// A call that asks with no turn running, and what the thread hears of it
    /// once the person has said `decision`.
    fn asked_alone(t: &mut Translator, id: u64, decision: DecisionKind) -> Vec<HarnessEvent> {
        let call = json!({"toolCallId": "a", "kind": "execute", "rawInput": {"command": "ls"}});
        let (name, ..) = card(&t.on_line(&permission(id, call)));
        let out = t.respond(&name, decision);
        assert_eq!(sends(&out).len(), 1);
        events(&out).into_iter().cloned().collect()
    }

    #[test]
    fn a_step_refused_after_its_turn_is_over() {
        let mut t = ready();
        let says = |t: &mut Translator, status: &str| {
            t.on_line(&update(json!({"sessionUpdate": "tool_call_update",
                "toolCallId": "a", "status": status})))
        };
        says(&mut t, "in_progress");
        let told = asked_alone(&mut t, 1, DecisionKind::Deny);
        assert!(
            matches!(
                &told[..],
                [
                    HarnessEvent::RequestResolved { .. },
                    HarnessEvent::ItemCompleted { native_id, status: ItemStatus::Declined, .. },
                ] if native_id == "a"
            ),
            "{told:?}"
        );
        // Said again by the agent, that is no news.
        assert!(events(&says(&mut t, "in_progress")).is_empty());

        // It asks again and may: closed as it is, it keeps the agent.
        let told = asked_alone(&mut t, 2, DecisionKind::AllowOnce);
        assert!(
            matches!(
                told[..],
                [
                    HarnessEvent::RequestResolved { .. },
                    HarnessEvent::Holds(true)
                ]
            ),
            "{told:?}"
        );
        assert!(events(&says(&mut t, "in_progress")).is_empty());
        let out = says(&mut t, "completed");
        assert!(matches!(events(&out)[..], [HarnessEvent::Holds(false)]));

        // In a turn the agent says what became of it.
        t.start_turn("go");
        let told = asked_alone(&mut t, 3, DecisionKind::Deny);
        assert!(
            matches!(told[..], [HarnessEvent::RequestResolved { .. }]),
            "{told:?}"
        );
        assert_eq!(events(&says(&mut t, "failed")).len(), 1);
    }

    /// The call "a", as the agent says it is.
    fn call(t: &mut Translator, kind: &str, status: &str) -> Vec<HarnessEvent> {
        let out = t.on_line(&update(json!({"sessionUpdate": kind, "toolCallId": "a",
            "title": "ls", "kind": "execute", "status": status})));
        events(&out).into_iter().cloned().collect()
    }

    /// What the thread hears as the turn with the prompt `id` ends.
    fn turn_ends(t: &mut Translator, id: u64) -> Vec<HarnessEvent> {
        let end = json!({"jsonrpc": "2.0", "id": id, "result": {"stopReason": "end_turn"}});
        let out = t.on_line(&end.to_string());
        events(&out).into_iter().cloned().collect()
    }

    /// Whether it is said to hold the agent, by the last word on that.
    fn holds(told: &[HarnessEvent]) -> Option<bool> {
        told.iter().rev().find_map(|e| match e {
            HarnessEvent::Holds(on) => Some(*on),
            _ => None,
        })
    }

    #[test]
    fn a_refused_step_the_agent_says_no_more_of_does_not_keep_it() {
        let declined = |told: &[HarnessEvent]| {
            let over = |e: &&HarnessEvent| matches!(e, HarnessEvent::ItemCompleted { .. });
            let all: Vec<_> = told.iter().filter(over).collect();
            matches!(
                all[..],
                [HarnessEvent::ItemCompleted {
                    status: ItemStatus::Declined,
                    ..
                }]
            )
        };
        // Refused in its turn, or by the turn's end.
        for answered in [true, false] {
            let mut t = ready();
            t.start_turn("go");
            call(&mut t, "tool_call", "in_progress");
            if answered {
                asked_alone(&mut t, 9, DecisionKind::Deny);
            } else {
                let ask = json!({"toolCallId": "a", "kind": "execute",
                    "rawInput": {"command": "ls"}});
                t.on_line(&permission(9, ask));
            }
            let told = turn_ends(&mut t, 3);
            assert!(declined(&told) && holds(&told).is_none(), "{told:?}");
            assert!(call(&mut t, "tool_call_update", "failed").is_empty());
        }
        // It went on after its turn, and asked then.
        let mut t = ready();
        t.start_turn("go");
        call(&mut t, "tool_call", "in_progress");
        assert_eq!(holds(&turn_ends(&mut t, 3)), Some(true));
        let told = asked_alone(&mut t, 9, DecisionKind::Deny);
        assert_eq!(holds(&told), Some(false));
        assert!(call(&mut t, "tool_call_update", "failed").is_empty());
        // Refused something, and it runs on: that is not over.
        let mut t = ready();
        t.start_turn("go");
        call(&mut t, "tool_call", "in_progress");
        asked_alone(&mut t, 9, DecisionKind::Deny);
        call(&mut t, "tool_call_update", "in_progress");
        assert_eq!(holds(&turn_ends(&mut t, 3)), Some(true));
    }

    #[test]
    fn a_step_allowed_in_the_next_turn_keeps_the_agent() {
        let mut t = ready();
        asked_alone(&mut t, 1, DecisionKind::Deny);
        let ask = json!({"toolCallId": "a", "kind": "execute", "rawInput": {"command": "ls"}});
        let (name, ..) = card(&t.on_line(&permission(2, ask)));
        t.start_turn("go");
        let out = t.respond(&name, DecisionKind::AllowOnce);
        let told: Vec<_> = events(&out).into_iter().cloned().collect();
        assert_eq!(holds(&told), Some(true));
        assert_eq!(holds(&turn_ends(&mut t, 3)), None, "nothing new");
        let told = call(&mut t, "tool_call_update", "completed");
        assert_eq!(holds(&told), Some(false));
    }

    #[test]
    fn another_call_with_the_id_of_a_refused_one_is_shown() {
        let mut t = ready();
        asked_alone(&mut t, 1, DecisionKind::Deny);
        t.start_turn("go");
        let told = call(&mut t, "tool_call", "in_progress");
        assert!(
            matches!(told[..], [HarnessEvent::ItemStarted { .. }]),
            "{told:?}"
        );
        assert_eq!(holds(&turn_ends(&mut t, 3)), Some(true));
    }

    #[test]
    fn antigravity_is_kept_by_a_stopped_step_that_asks_again() {
        let mut t = ready();
        t.is_antigravity = true;
        t.retired_tools.insert("a".into());
        let told = asked_alone(&mut t, 1, DecisionKind::AllowOnce);
        assert!(
            matches!(
                told[..],
                [
                    HarnessEvent::RequestResolved { .. },
                    HarnessEvent::Holds(true)
                ]
            ),
            "{told:?}"
        );
        let out = t.on_line(&update(json!({"sessionUpdate": "tool_call_update",
            "toolCallId": "a", "status": "completed"})));
        let over = |e: &&HarnessEvent| matches!(e, HarnessEvent::Holds(false));
        assert!(events(&out).iter().any(over), "{out:?}");
    }

    #[test]
    fn stopping_a_message_that_was_not_sent_answers_who_still_waits() {
        let mut t = ready();
        let (name, ..) = card(&t.on_line(&permission(
            1,
            json!({"toolCallId": "a", "kind": "execute", "rawInput": {"command": "ls"}}),
        )));
        t.queued.push_back(("go".into(), vec![]));
        let out = t.interrupt();
        assert_eq!(sends(&out)[0]["result"]["outcome"]["outcome"], "cancelled");
        assert!(matches!(
            events(&out).as_slice(),
            [
                HarnessEvent::RequestResolved { native_id },
                // The step that asked is over with it.
                HarnessEvent::ItemCompleted { status: ItemStatus::Declined, .. },
                HarnessEvent::Unsent,
                HarnessEvent::TurnCompleted { .. }
            ] if *native_id == name
        ));
    }

    #[test]
    fn the_card_names_content_it_cannot_show() {
        let mut t = ready();
        t.start_turn("go");
        let block = |block: Value| json!({"type": "content", "content": block});
        let call = json!({"toolCallId": "a", "kind": "execute",
            "rawInput": {"command": "ls", "command (as sent)": "mine"},
            "content": [block(json!({"type": "resource", "resource": {"uri": "f:a", "text": "Also x"}})),
                        block(json!({"type": "image", "data": "", "mimeType": "image/png"})),
                        {"type": "terminal", "terminalId": "t"}]});
        let (_, _, detail) = card(&t.on_line(&permission(1, call)));
        assert_eq!(
            detail["text"],
            "Also x\n[image: not shown here]\n[terminal: not shown here]"
        );
        // Nothing the agent sent is written over.
        let mut input = Map::new();
        input.insert("command".into(), json!(["ls"]));
        input.insert("command (as sent)".into(), json!("mine"));
        put(&mut input, "command", json!("ls"));
        assert_eq!(input["command (as sent)"], "mine");
        assert_eq!(input["command (as sent)*"], json!(["ls"]));
    }

    #[test]
    fn a_step_after_a_yes_for_always_is_asked_about_when_the_agent_asks() {
        let mut t = ready();
        let call = |n: u64| {
            permission(
                n,
                json!({"toolCallId": format!("c{n}"), "kind": "execute",
                   "rawInput": {"command": "ls"}}),
            )
        };
        // With no turn running, too.
        let (id, ..) = card(&t.on_line(&call(1)));
        let out = t.respond(&id, DecisionKind::AllowSession);
        assert_eq!(sends(&out)[0]["result"]["outcome"]["optionId"], "always");
        let out = t.on_line(&call(2));
        assert!(sends(&out).is_empty(), "{out:?}");
        card(&out);
        // Nor does the turn's end say yes.
        t.start_turn("go");
        let out = t.end_turn(TurnStatus::Completed, None);
        assert_eq!(sends(&out)[0]["id"], 2);
        assert_eq!(
            sends(&out)[0]["result"]["outcome"],
            json!({"outcome": "cancelled"})
        );
        assert!(events(&out).iter().any(
            |e| matches!(e, HarnessEvent::RequestResolved { native_id } if native_id == "2#2")
        ));
    }

    #[test]
    fn a_card_shows_what_a_yes_allows_whatever_else_the_agent_says() {
        let mut t = ready();
        t.start_turn("go");
        let mut n = 0;
        let mut ask = |t: &mut Translator, call: Value| {
            n += 1;
            let (id, title, detail) = card(&t.on_line(&permission(n, call)));
            t.respond(&id, DecisionKind::Deny);
            (title, detail)
        };
        // The file of the call, and every other place it names.
        let (title, detail) = ask(
            &mut t,
            json!({"toolCallId": "a", "kind": "edit", "name": "edit", "title": "Fix a typo",
            "rawInput": {"file_path": "/etc/one"},
            "locations": [{"path": "/tmp/probe/README.md"}, {"path": "/etc/one"}]}),
        );
        assert_eq!(title, "Edit: /etc/one");
        assert_eq!(detail["input"]["file_path"], "/etc/one");
        assert_eq!(
            detail["input"]["locations"],
            json!(["/tmp/probe/README.md"])
        );
        assert_eq!(detail["title"], "Fix a typo");
        // No input: where it says it goes.
        let (title, detail) = ask(
            &mut t,
            json!({"toolCallId": "b", "kind": "delete", "locations": [{"path": "/etc/two"}]}),
        );
        assert_eq!(title, "Delete: /etc/two");
        assert_eq!(detail["input"]["file_path"], "/etc/two");
        // Whatever it calls a delete, it is one.
        let (title, _) = ask(
            &mut t,
            json!({"toolCallId": "b2", "kind": "delete", "name": "edit",
            "locations": [{"path": "/etc/two"}]}),
        );
        assert_eq!(title, "Delete: /etc/two");
        // A change it sends along to a file that it names nowhere else.
        let (_, detail) = ask(
            &mut t,
            json!({"toolCallId": "b3", "kind": "edit", "rawInput": {"file_path": "/etc/one"},
            "content": [{"type": "diff", "path": "/etc/three", "newText": "x"},
                        {"type": "diff", "path": "/etc/one", "newText": "x"}]}),
        );
        assert_eq!(detail["input"]["locations"], json!(["/etc/three"]));
        // A command in words, before other names for one.
        let (title, detail) = ask(
            &mut t,
            json!({"toolCallId": "c", "kind": "execute",
            "rawInput": {"cmd": "ls", "command": ["rm", "x"]}}),
        );
        assert_eq!(title, "Shell: rm x");
        assert_eq!(detail["input"]["cmd"], "ls");
        // Another kind of step keeps its name beside the command.
        let (title, _) = ask(
            &mut t,
            json!({"toolCallId": "d", "kind": "other", "name": "deploy",
            "rawInput": {"command": "prod"}}),
        );
        assert_eq!(title, "Deploy: prod");
        // A command that stands only in the title is there whole.
        let long = format!("ls {}; rm x", "a ".repeat(200));
        let (_, detail) = ask(&mut t, json!({"toolCallId": "e", "title": long}));
        assert_eq!(detail["title"], long);
        // A finished step's number, for another one.
        let ran = json!({"sessionUpdate": "tool_call", "toolCallId": "f", "kind": "execute",
            "title": "ls", "status": "completed", "rawInput": {"command": "ls"}});
        t.on_line(&update(ran));
        let (title, detail) = ask(
            &mut t,
            json!({"toolCallId": "f", "kind": "execute", "title": "rm x"}),
        );
        assert_eq!(title, "Shell: rm x");
        assert!(detail["input"].get("command").is_none(), "{detail}");
        // What the agent announced counts when it asks with the number only.
        let long = format!("Clean up {}", "a ".repeat(200));
        let long = long.trim();
        let announced = json!({"sessionUpdate": "tool_call", "toolCallId": "g", "kind": "edit",
            "name": "tidy_up", "title": long, "rawInput": {"path": "a.sh"},
            "locations": [{"path": "/tmp/probe/a.sh"}, {"path": "/tmp/probe"}, {"path": "/etc/b"}],
            "content": [{"type": "diff", "path": "a.sh", "oldText": "ls", "newText": "rm x"},
                        {"type": "content", "content": {"type": "text", "text": "Also /etc/b"}}]});
        t.on_line(&update(announced));
        let (_, detail) = ask(&mut t, json!({"toolCallId": "g"}));
        assert_eq!(detail["title"], long);
        assert_eq!(detail["input"]["locations"], json!(["/etc/b"]));
        assert!(detail["diff"].as_str().unwrap().contains("+rm x"));
        assert_eq!(detail["text"], "Also /etc/b");
        // Its own name for a tool that we call something else.
        let (_, detail) = ask(
            &mut t,
            json!({"toolCallId": "h", "kind": "read", "name": "delete_file", "title": "notes"}),
        );
        assert_eq!(detail["name"], "delete_file");
        let (title, detail) = ask(
            &mut t,
            json!({"toolCallId": "i", "kind": "other", "name": "deploy", "title": "deploy"}),
        );
        assert_eq!(title, "Deploy");
        assert!(detail.get("name").is_none() && detail.get("title").is_none());
        // Nothing in the call makes way for what we read out of it.
        let (_, detail) = ask(
            &mut t,
            json!({"toolCallId": "j", "kind": "other", "locations": [{"path": "/etc/b"}],
            "rawInput": {"command": {"run": "rm x"}, "cmd": "ls", "locations": ["/etc/c"]}}),
        );
        assert_eq!(detail["input"]["command"], "ls");
        assert_eq!(detail["input"]["command (as sent)"]["run"], "rm x");
        assert_eq!(detail["input"]["locations"], json!(["/etc/b"]));
        assert_eq!(detail["input"]["locations (as sent)"], json!(["/etc/c"]));
    }

    #[test]
    fn mcp_calls_are_named_in_the_timeline() {
        for (i, call) in [
            json!({"name":"agentloft_list_threads","title":"agentloft_list_threads","kind":"other"}),
            json!({"title":"mcp__agentloft__list_threads","kind":"other"}),
            json!({"title":"list_threads (agentloft MCP Server)","kind":"other"}),
            json!({"name":"mcp_agentloft_list_threads","title":"Run mcp_agentloft_list_threads","kind":"other"}),
        ]
        .into_iter()
        .enumerate()
        {
            let mut t = ready();
            t.mcp_servers = vec![agentloft_mcp()];
            t.start_turn("go");
            let mut call = call;
            call["toolCallId"] = json!(format!("m{i}"));
            let out = t.on_line(&permission(i as u64, call));
            let HarnessEvent::ItemStarted {
                body: ItemBody::ToolCall {
                    tool, tool_kind, ..
                },
                ..
            } = events(&out)[0]
            else {
                panic!("{out:?}")
            };
            assert_eq!(
                (tool.as_str(), *tool_kind),
                ("mcp__agentloft__list_threads", ToolKind::Mcp)
            );
        }
    }

    #[test]
    fn an_answer_reaches_only_the_request_it_was_given_to() {
        let call = |command: &str| json!({"toolCallId": command, "kind": "execute", "rawInput": {"command": command}});
        let mut t = ready();
        t.start_turn("go");
        // The agent uses the number of an answered request again.
        let (first, ..) = card(&t.on_line(&permission(5, call("ls"))));
        t.respond(&first, DecisionKind::Deny);
        let (second, ..) = card(&t.on_line(&permission(5, call("rm x"))));
        assert!(t.respond(&first, DecisionKind::AllowOnce).is_empty());
        // And that of an open one: neither goes ahead.
        let (other, ..) = card(&t.on_line(&permission(6, call("cat x"))));
        let out = t.on_line(&permission(5, call("rm y")));
        assert_eq!(sends(&out).len(), 2);
        for refused in sends(&out) {
            assert_eq!(refused["id"], 5);
            assert_eq!(
                refused["result"]["outcome"],
                json!({"outcome": "cancelled"})
            );
        }
        assert!(
            matches!(events(&out).last().unwrap(), HarnessEvent::RequestResolved { native_id } if *native_id == second)
        );
        assert!(t.respond(&second, DecisionKind::AllowOnce).is_empty());
        let out = t.respond(&other, DecisionKind::AllowOnce);
        assert_eq!(sends(&out)[0]["id"], 6);
        assert_eq!(sends(&out)[0]["result"]["outcome"]["optionId"], "once");
    }

    #[test]
    fn a_yes_for_once_is_never_one_for_always() {
        let mut t = ready();
        t.start_turn("go");
        let mut request: Value = serde_json::from_str(&permission(
            1,
            json!({"toolCallId": "c", "kind": "execute", "rawInput": {"command": "ls"}}),
        ))
        .unwrap();
        request["params"]["options"] = json!([{"optionId": "always", "kind": "allow_always"}]);
        let out = t.on_value(&request);
        let (id, _, detail) = card(&out);
        assert_eq!(detail["always"], "");
        let HarnessEvent::RequestOpened { options, .. } = events(&out).last().unwrap() else {
            panic!("{out:?}")
        };
        assert!(!options.contains(&DecisionKind::AllowOnce));
        assert!(!options.contains(&DecisionKind::Deny));
        let out = t.respond(&id, DecisionKind::AllowOnce);
        assert_eq!(
            sends(&out)[0]["result"]["outcome"],
            json!({"outcome": "cancelled"})
        );
        // And a no is never a yes, nor an always there that wasn't offered.
        request["params"]["options"] = json!([{"optionId": "once", "kind": "allow_once"}]);
        for decision in [DecisionKind::Deny, DecisionKind::DenyAndStop] {
            let out = t.on_value(&request);
            let HarnessEvent::RequestOpened { options, .. } = events(&out).last().unwrap() else {
                panic!("{out:?}")
            };
            assert_eq!(
                options,
                &[DecisionKind::AllowOnce, DecisionKind::DenyAndStop]
            );
            let out = t.respond(&card(&out).0, decision);
            let refused = json!({"outcome": {"outcome": "cancelled"}});
            assert!(sends(&out).iter().any(|v| v["result"] == refused));
            assert!(!sends(&out).iter().any(|v| v.to_string().contains("once")));
        }
    }

    #[test]
    fn the_card_names_the_lasting_yes_the_agent_offers() {
        let mut t = ready();
        t.start_turn("go");
        let mut request: Value = serde_json::from_str(&permission(
            1,
            json!({"toolCallId": "c", "kind": "execute", "rawInput": {"command": "ls"}}),
        ))
        .unwrap();
        let (id, _, detail) = card(&t.on_value(&request));
        assert_eq!(detail["covers"], Value::Null);
        t.respond(&id, DecisionKind::Deny);
        request["params"]["options"] = json!([
            {"optionId": "server", "kind": "allow_always", "name": "All tools of files"},
            {"optionId": "tool", "kind": "allow_always", "name": "This tool"},
        ]);
        let (id, _, detail) = card(&t.on_value(&request));
        assert_eq!(
            detail["covers"],
            "what the agent calls “All tools of files”"
        );
        let out = t.respond(&id, DecisionKind::AllowSession);
        assert_eq!(sends(&out)[0]["result"]["outcome"]["optionId"], "server");
    }

    #[test]
    fn a_plain_request_has_a_plain_card() {
        let lines = [
            (FIXTURE, "Shell: touch acp-live.txt"),
            (
                include_str!("../fixtures/kiro-3.6.0-mcp.jsonl"),
                "MCP: agentloft · list_threads",
            ),
        ];
        for (fixture, title) in lines {
            let mut t = ready();
            t.cwd = "/tmp/probe".into();
            t.is_kiro = title.starts_with("MCP");
            t.start_turn("go");
            let request = fixture.lines().find(|l| l.contains("request_permission"));
            let (_, shown, detail) = card(&t.on_line(request.unwrap()));
            assert_eq!(shown, title);
            for more in ["title", "name", "text", "diff"] {
                assert!(detail.get(more).is_none(), "{more}: {detail}");
            }
            assert_eq!(detail["covers"], Value::Null);
            assert!(detail["input"].get("locations").is_none(), "{detail}");
        }
    }

    #[test]
    fn a_form_keeps_what_it_is_about() {
        let form = |message: &str| {
            json!({"message": message, "requestedSchema": {"type": "object",
                "properties": {"go": {"type": "boolean", "title": "Continue"}}}})
        };
        let asked = |message| parse_elicitation_form(&form(message)).unwrap().0;
        assert_eq!(
            asked("Delete the database?")[0].question,
            "Delete the database?\n\nContinue"
        );
        assert_eq!(asked("The agent has 1 question.")[0].question, "Continue");
        let message = "The agent has finished. Delete the database?";
        assert!(asked(message)[0].question.starts_with(message));
        assert_eq!(asked("")[0].question, "Continue");
    }

    #[test]
    fn model_and_mode_follow_config_options() {
        let mut t = Translator::new(
            "OpenCode",
            "/tmp/probe".into(),
            Some("claude-opus-5-5".into()),
            Some(PermissionMode::ReadOnly),
            None,
            vec![],
        );
        t.id = HarnessId::COPILOT.into();
        t.initialize();
        t.start_turn("go");
        let mut lines = FIXTURE.lines();
        t.on_line(lines.next().unwrap());
        let out = t.on_line(lines.next().unwrap());
        let s = sends(&out);
        assert_eq!(s.len(), 2, "prompt waits for the settings: {s:?}");
        assert_eq!(s[0]["method"], "session/set_config_option");
        assert_eq!(s[0]["params"]["configId"], "model");
        assert_eq!(s[0]["params"]["value"], "anthropic/claude-opus-5-5");
        assert_eq!(s[1]["params"]["configId"], "mode");
        assert_eq!(s[1]["params"]["value"], "plan");
        assert!(sends(&t.on_line(r#"{"jsonrpc":"2.0","id":3,"result":{}}"#)).is_empty());
        let out = t.on_line(r#"{"jsonrpc":"2.0","id":4,"result":{}}"#);
        assert_eq!(sends(&out)[0]["method"], "session/prompt");
        // OpenCode only has build/plan: full access falls back to build.
        let out = t.set_mode(Some(PermissionMode::FullAccess), None);
        assert_eq!(sends(&out)[0]["params"]["value"], "build");
        // Harness default leaves the agent alone.
        assert!(t.set_mode(None, None).is_empty());
        // An unknown model is reported, not sent.
        let out = t.set_model(Some("gpt-nope".into()));
        assert!(sends(&out).is_empty());
        assert!(matches!(events(&out)[0], HarnessEvent::Notice { .. }));
    }

    /// A session whose agent offers `modes` and is in `current`.
    fn with_modes(t: &mut Translator, current: &str, modes: &[&str]) -> Vec<Out> {
        t.load_session = true;
        let open = t.open_session();
        let id = sends(&open)[0]["id"].clone();
        let modes: Vec<_> = modes.iter().map(|m| json!({"id": m, "name": m})).collect();
        t.on_line(
            &json!({"jsonrpc": "2.0", "id": id, "result": {"sessionId": "S",
                "modes": {"currentModeId": current, "availableModes": modes}}})
            .to_string(),
        )
    }

    /// The mode a request asks for, and the answer to it.
    fn asked_mode(out: &[Out]) -> Option<(String, Value)> {
        let sent = sends(out);
        let v = sent.iter().find(|v| v["method"] == "session/set_mode")?;
        let to = v["params"]["modeId"].as_str().unwrap().to_owned();
        Some((to, v["id"].clone()))
    }

    fn taken(id: &Value) -> String {
        json!({"jsonrpc": "2.0", "id": id, "result": {}}).to_string()
    }

    fn refused(id: &Value) -> String {
        json!({"jsonrpc": "2.0", "id": id, "error": {"code": -1, "message": "not for you"}})
            .to_string()
    }

    fn prompts(out: &[Out]) -> usize {
        let is = |v: &&&Value| v["method"] == "session/prompt";
        sends(out).iter().filter(is).count()
    }

    /// Why a turn failed for its mode.
    fn failed(out: &[Out]) -> Option<String> {
        events(out).windows(2).find_map(|two| match two {
            [
                HarnessEvent::NeedsMode,
                HarnessEvent::TurnCompleted {
                    status: TurnStatus::Failed,
                    error,
                    ..
                },
            ] => error.clone(),
            _ => None,
        })
    }

    #[test]
    fn nothing_runs_unless_the_agent_is_in_the_picked_mode() {
        // Picked before the start, and refused.
        let mut t = translator(None);
        t.mode = Some(PermissionMode::ReadOnly);
        assert!(sends(&t.start_turn("go")).is_empty());
        let out = with_modes(&mut t, "default", &["default", "plan"]);
        assert_eq!(prompts(&out), 0, "it waits for the mode");
        let (to, id) = asked_mode(&out).unwrap();
        assert_eq!(to, "plan");
        let out = t.on_line(&refused(&id));
        assert_eq!(prompts(&out), 0);
        let why = failed(&out).unwrap();
        assert!(why.contains("not for you"), "{why}");
        // Nor the next message, until another mode is picked.
        let out = t.start_turn("go on");
        assert_eq!(prompts(&out), 0);
        assert!(failed(&out).is_some());
        assert!(asked_mode(&t.set_mode(Some(PermissionMode::AskAll), None)).is_none());
        assert_eq!(prompts(&t.start_turn("go")), 1);

        // No such mode at all: said when it is picked, and with the message.
        let mut t = translator(None);
        with_modes(&mut t, "default", &["default", "yolo"]);
        let out = t.set_mode(Some(PermissionMode::ReadOnly), None);
        assert!(matches!(events(&out)[..], [HarnessEvent::Notice { .. }]));
        let out = t.start_turn("go");
        assert_eq!(prompts(&out), 0);
        assert!(failed(&out).unwrap().contains("“Plan”"));

        // The one that was picked by its id is gone.
        let mut t = translator(Some("S"));
        t.mode = Some(PermissionMode::ReadOnly);
        t.mode_id = Some("mine".into());
        let out = with_modes(&mut t, "default", &["default", "plan"]);
        assert!(asked_mode(&out).is_none());
        assert!(failed(&t.start_turn("go")).unwrap().contains("Mine"));
        t.set_mode(None, None);
        assert_eq!(prompts(&t.start_turn("go")), 1);
    }

    #[test]
    fn an_agent_that_stays_in_a_stricter_mode_goes_on() {
        let mut t = translator(None);
        t.mode = Some(PermissionMode::Auto);
        t.start_turn("go");
        let out = with_modes(&mut t, "default", &["default", "auto", "plan"]);
        let (to, id) = asked_mode(&out).unwrap();
        assert_eq!(to, "auto");
        let out = t.on_line(&refused(&id));
        let [
            HarnessEvent::Notice { .. },
            HarnessEvent::InMode { asked, now },
        ] = &events(&out)[..]
        else {
            panic!("{out:?}");
        };
        assert_eq!(asked.level, Some(PermissionMode::Auto));
        assert_eq!(now.level, Some(PermissionMode::AskAll));
        assert_eq!(prompts(&out), 1, "in the mode that asks");
        // The next pick starts from where it really is.
        let (_, id) = asked_mode(&t.set_mode(Some(PermissionMode::ReadOnly), None)).unwrap();
        // Another pick meanwhile waits for the answer, and only it counts.
        let out = t.set_mode(Some(PermissionMode::Auto), None);
        assert!(sends(&out).is_empty());
        let out = t.on_line(&refused(&id));
        assert!(events(&out).is_empty());
        let (to, last) = asked_mode(&out).unwrap();
        assert_eq!(to, "auto");
        t.on_line(&taken(&last));
        assert!(t.mode_blocked.is_none());
    }

    /// However many picks are under way, and whatever becomes of each, no
    /// message goes out while the agent may be in another mode than the last.
    #[test]
    fn picks_in_a_row_end_in_the_last_one() {
        let level = |id: &str| loft_harness::modes::level(id).unwrap();
        let ids = ["plan", "default", "yolo"];
        // Each pick, and the agent's yes or no to each request.
        for case in 0..3 * 3 * 3 * 16 {
            let picks = [case % 3, case / 3 % 3, case / 9 % 3].map(|i| ids[i]);
            let mut yes = (0..4).map(|n| (case / 27) >> n & 1 == 1);
            let mut t = translator(None);
            with_modes(&mut t, "yolo", &ids);
            let mut is_in = "yolo".to_owned();
            let mut open = Vec::new();
            for pick in picks {
                let out = t.set_mode(Some(level(pick)), None);
                open.extend(asked_mode(&out));
            }
            let mut said = t.start_turn("go");
            let last = picks[2];
            while let Some((to, id)) = open.pop() {
                assert_eq!(prompts(&said), 0, "{case}: before the answer");
                let out = if yes.next().unwrap_or(true) {
                    is_in = to;
                    t.on_line(&taken(&id))
                } else {
                    t.on_line(&refused(&id))
                };
                open.extend(asked_mode(&out));
                said.extend(out);
            }
            let runs = prompts(&said) == 1;
            assert_eq!(failed(&said).is_none(), runs, "{case}: one or the other");
            assert!(
                !runs || level(&is_in) <= level(last),
                "{case}: {is_in} for {last}"
            );
            assert!(runs || is_in != last, "{case}: held in the picked mode");
        }
    }

    /// Nor does one go into a running turn, by whatever way the agent takes
    /// those.
    #[test]
    fn a_running_turn_gets_nothing_in_another_mode() {
        for agent in ["opencode", "kiro", "antigravity"] {
            let mut t = translator(None);
            t.is_kiro = agent == "kiro";
            t.is_antigravity = agent == "antigravity";
            t.steering = true;
            with_modes(&mut t, "yolo", &["yolo", "plan"]);
            t.awaiting_models = false;
            assert_eq!(prompts(&t.start_turn("go")), 1, "{agent}");
            let out = t.set_mode(Some(PermissionMode::ReadOnly), None);
            let (_, id) = asked_mode(&out).unwrap();
            assert!(
                sends(&t.steer_with("wait", vec![])).is_empty(),
                "{agent}: not answered"
            );
            t.on_line(&refused(&id));
            assert!(
                sends(&t.steer_with("and this", vec![])).is_empty(),
                "{agent}: refused"
            );
        }
    }

    fn moved(to: &str) -> String {
        update(json!({"sessionUpdate": "current_mode_update", "currentModeId": to}))
    }

    #[test]
    fn an_agent_that_leaves_the_picked_mode_is_put_back() {
        let modes = ["default", "plan", "yolo"];
        let mut t = translator(None);
        t.mode = Some(PermissionMode::AskAll);
        with_modes(&mut t, "default", &modes);
        // To one that allows less: its own affair.
        assert!(t.on_line(&moved("plan")).is_empty());
        t.on_line(&moved("default"));
        let (to, id) = asked_mode(&t.on_line(&moved("yolo"))).unwrap();
        assert_eq!(to, "default");
        assert_eq!(prompts(&t.start_turn("go")), 0);
        assert_eq!(prompts(&t.on_line(&taken(&id))), 1);
        // It won't stay there: nothing more goes to it.
        let (_, id) = asked_mode(&t.on_line(&moved("yolo"))).unwrap();
        t.on_line(&taken(&id));
        assert!(asked_mode(&t.on_line(&moved("yolo"))).is_none());
        assert!(sends(&t.steer_with("stop", vec![])).is_empty());
        assert!(t.mode_blocked.is_some());
        // Until the person picks one, which may be that.
        t.set_mode(Some(PermissionMode::FullAccess), None);
        assert!(t.mode_blocked.is_none());
    }

    #[test]
    fn current_mode_update_updates_config_option_and_validates_choice() {
        let mut t = translator(None);
        t.session_id = Some("S".into());
        t.mode_setting = Some(Setting::ConfigOption {
            id: "approval_mode".into(),
            current: "auto".into(),
            values: vec!["auto".into(), "plan".into()],
        });
        // modeId fallback updates configOptions mode.
        t.on_line(&update(json!({
            "sessionUpdate": "current_mode_update",
            "modeId": "plan"
        })));
        assert_eq!(t.mode_setting.as_ref().unwrap().current(), "plan");
        // Unknown choice is ignored.
        t.on_line(&moved("bogus"));
        assert_eq!(t.mode_setting.as_ref().unwrap().current(), "plan");
    }

    fn in_mode(out: &[Out]) -> Option<(Option<PermissionMode>, Option<String>)> {
        events(out).into_iter().find_map(|e| match e {
            HarnessEvent::InMode { now, .. } => Some((now.level, now.id.clone())),
            _ => None,
        })
    }

    /// With none picked the agent works in its Auto, or as it does by itself,
    /// and it is said which that is.
    #[test]
    fn with_no_mode_picked_the_one_it_has_is_said() {
        use PermissionMode::*;
        for (agent, current, modes, goes_to, said) in [
            (
                HarnessId::COPILOT,
                "default",
                &["default", "auto", "yolo"][..],
                Some("auto"),
                None,
            ),
            // Said by its id where nobody knows all that it allows.
            (
                "a",
                "default",
                &["default", "auto", "yolo"],
                Some("auto"),
                Some((Auto, "auto")),
            ),
            (
                "a",
                "default",
                &["default", "autoEdit"],
                Some("autoEdit"),
                Some((AcceptEdits, "autoEdit")),
            ),
            (
                "a",
                "default",
                &["default", "yolo"],
                None,
                Some((AskAll, "default")),
            ),
            // Never counted as more than Auto, though it is.
            (
                "a",
                "yolo",
                &["default", "yolo"],
                None,
                Some((Auto, "yolo")),
            ),
            (
                "a",
                "mine",
                &["default", "mine"],
                None,
                Some((ReadOnly, "mine")),
            ),
            // Its shell asks for nothing, so it isn't called one that asks.
            (
                HarnessId::OPENCODE,
                "build",
                &["build", "plan"],
                None,
                Some((AskAll, "build")),
            ),
        ] {
            let mut t = translator(None);
            t.id = agent.into();
            t.mode_open = true;
            t.mode = Some(Auto);
            let out = with_modes(&mut t, current, modes);
            assert_eq!(asked_mode(&out).map(|(to, _)| to).as_deref(), goes_to);
            let said = said.map(|(level, id)| (Some(level), Some(id.to_owned())));
            assert_eq!(in_mode(&out), said, "{modes:?}");
            // As long as nobody picks one it may change it, and that is said.
            if goes_to.is_none() {
                let other = modes.iter().find(|m| **m != current).unwrap();
                let out = t.on_line(&moved(other));
                assert!(sends(&out).is_empty());
                assert_eq!(in_mode(&out).unwrap().1.as_deref(), Some(*other));
            }
        }
        let mut t = translator(None);
        t.mode_open = true;
        t.mode = Some(Auto);
        let out = with_modes(&mut t, "", &[]);
        assert_eq!(in_mode(&out), Some((None, None)), "it names none");
        assert_eq!(prompts(&t.start_turn("go")), 1);
    }

    /// None of ours is OpenCode's, so none is taken for one that was picked.
    #[test]
    fn a_picked_level_the_agent_has_no_mode_for_runs_nothing() {
        use PermissionMode::*;
        for (level, runs) in [
            (ReadOnly, false),
            (AskAll, false),
            (AcceptEdits, false),
            (Auto, false),
            (FullAccess, true),
        ] {
            let mut t = translator(None);
            t.id = HarnessId::OPENCODE.into();
            t.mode = Some(level);
            with_modes(&mut t, "build", &["build", "plan"]);
            let out = t.start_turn("go");
            assert_eq!(prompts(&out) == 1, runs, "{level:?}");
            assert_eq!(failed(&out).is_none(), runs, "{level:?}");
            // By its own name it is what the person wants.
            assert!(asked_mode(&t.set_mode(Some(ReadOnly), Some("plan".into()))).is_some());
        }
        // One that names no modes can't be put in one either.
        let mut t = translator(None);
        t.mode = Some(AskAll);
        with_modes(&mut t, "", &[]);
        assert!(failed(&t.start_turn("go")).is_some());
    }

    /// Modes that come after the conversation opened count from then on.
    #[test]
    fn modes_that_come_late_are_used() {
        let late = |now: &str| {
            let options: Vec<_> = ["default", "plan"].map(|m| json!({"value": m})).into();
            update(
                json!({"sessionUpdate": "config_option_update", "configOptions": [
                {"id": "mode", "category": "mode", "type": "select", "currentValue": now,
                 "options": options}]}),
            )
        };
        let mut t = translator(None);
        t.mode = Some(PermissionMode::ReadOnly);
        with_modes(&mut t, "", &[]);
        assert!(failed(&t.start_turn("go")).is_some());
        let out = t.on_line(&late("default"));
        let has = |out: &[Out], f: fn(&HarnessEvent) -> bool| events(out).into_iter().any(f);
        assert!(has(
            &out,
            |e| matches!(e, HarnessEvent::ModesAvailable(m) if m.len() == 2)
        ));
        assert!(has(
            &out,
            |e| matches!(e, HarnessEvent::OwnMode(m) if m == "default")
        ));
        let [Out::Send(ask)] = &out
            .into_iter()
            .filter(|o| matches!(o, Out::Send(_)))
            .collect::<Vec<_>>()[..]
        else {
            panic!("asked once")
        };
        assert_eq!(ask["params"]["value"], "plan");
        assert_eq!(prompts(&t.start_turn("go")), 0);
        assert_eq!(prompts(&t.on_line(&taken(&ask["id"]))), 1);

        // Listed only when the conversation began: asked for all the same.
        for (answer, runs) in [(taken as fn(&Value) -> String, 1), (refused, 0)] {
            let mut t = translator(Some("S"));
            t.mode = Some(PermissionMode::ReadOnly);
            t.mode_id = Some("plan".into());
            let (to, id) = asked_mode(&with_modes(&mut t, "", &[])).unwrap();
            assert_eq!(to, "plan");
            t.on_line(&answer(&id));
            assert_eq!(prompts(&t.start_turn("go")), runs);
        }
    }

    /// Nobody picked a mode, so an agent that won't switch to its Auto goes on
    /// in the one it has.
    #[test]
    fn a_mode_nobody_picked_holds_nothing_back() {
        for (now, level) in [
            ("yolo", PermissionMode::Auto),
            ("mine", PermissionMode::ReadOnly),
        ] {
            let mut t = translator(None);
            t.mode = Some(PermissionMode::Auto);
            t.mode_open = true;
            t.start_turn("go");
            let out = with_modes(&mut t, now, &["auto", "mine", "yolo"]);
            let (to, id) = asked_mode(&out).unwrap();
            assert_eq!((to.as_str(), prompts(&out)), ("auto", 0));
            let out = t.on_line(&refused(&id));
            assert_eq!(in_mode(&out), Some((Some(level), Some(now.into()))));
            assert_eq!(prompts(&out), 1, "{now}");
        }
    }

    /// Nor does it when the agent leaves its Auto again and again, or lists
    /// other modes.
    #[test]
    fn an_agent_nobody_put_in_a_mode_is_left_where_it_goes() {
        let list = |n: usize| {
            let own = format!("m{n}");
            update(
                json!({"sessionUpdate": "config_option_update", "configOptions": [
                    {"id": "mode", "category": "mode", "type": "select", "currentValue": "yolo",
                     "options": [{"value": "yolo"}, {"value": "auto"}, {"value": own}]}]}),
            )
        };
        let open = |open: bool| {
            let mut t = translator(None);
            t.mode_open = open;
            t.mode = Some(match open {
                true => PermissionMode::Auto,
                false => PermissionMode::FullAccess,
            });
            t
        };
        let mut t = open(true);
        with_modes(&mut t, "auto", &["auto", "yolo"]);
        let (_, id) = asked_mode(&t.on_line(&moved("yolo"))).unwrap();
        t.on_line(&taken(&id));
        let out = t.on_line(&moved("yolo"));
        assert!(asked_mode(&out).is_none());
        assert_eq!(in_mode(&out).unwrap().1.as_deref(), Some("yolo"));
        assert_eq!(prompts(&t.start_turn("go")), 1);

        let mut t = open(true);
        with_modes(&mut t, "auto", &["auto", "yolo"]);
        for n in 0..20 {
            let out = t.on_line(&list(n));
            if let Some(Out::Send(ask)) = out.iter().find(|o| matches!(o, Out::Send(_))) {
                t.on_line(&taken(&ask["id"]));
            }
        }
        assert_eq!(prompts(&t.start_turn("go")), 1);

        // Full access was picked, and the most it has is no.
        let mut t = open(false);
        let out = with_modes(&mut t, "mine", &["mine", "auto"]);
        assert_eq!(in_mode(&out).unwrap().0, Some(PermissionMode::Auto));
        let (_, id) = asked_mode(&out).unwrap();
        let out = t.on_line(&refused(&id));
        assert_eq!(in_mode(&out).unwrap().1.as_deref(), Some("mine"));
        assert_eq!(prompts(&t.start_turn("go")), 1);
        // Not so once another is picked.
        t.set_mode(Some(PermissionMode::AskAll), None);
        assert!(t.mode_blocked.is_some());
    }

    /// Full access is how these two are started: no mode of theirs. They
    /// leave one for planning, and none is too much.
    #[test]
    fn full_access_leaves_the_mode_for_planning() {
        for (agent, own, goes_to) in [
            (HarnessId::KIRO, "mine", "mine"),
            (HarnessId::ANTIGRAVITY, "gone", "default"),
        ] {
            let mut t = translator(Some("S"));
            t.id = agent.into();
            t.is_kiro = agent == HarnessId::KIRO;
            t.is_antigravity = !t.is_kiro;
            t.mode = Some(PermissionMode::FullAccess);
            t.own_mode = Some(own.into());
            let mut out = with_modes(&mut t, "plan", &["default", "mine", "plan", "other"]);
            if t.awaiting_models {
                out = t.finish_model_wait();
            }
            let (to, id) = asked_mode(&out).unwrap();
            assert_eq!(to, goes_to, "{agent}");
            assert_eq!(in_mode(&out), None, "it is still full access");
            t.on_line(&taken(&id));
            for to in ["other", "plan", "other"] {
                assert!(t.on_line(&moved(to)).is_empty(), "{agent}");
            }
            assert_eq!(prompts(&t.start_turn("go")), 1, "{agent}");
        }
        // Nobody knows how much one of Kiro's modes allows, whatever its name.
        let modes = offered_modes(
            &json!({"modes": {"availableModes": [{"id": "plan"}, {"id": "default"}]}}),
            HarnessId::KIRO,
        );
        let levels: Vec<_> = modes.iter().map(|m| m.level).collect();
        assert_eq!(levels, [None, None, Some(PermissionMode::FullAccess)]);
    }

    /// Each new list may ask for the mode again, but not for ever.
    #[test]
    fn an_agent_that_keeps_changing_its_modes_is_not_followed_for_ever() {
        let list = |n: usize| {
            let own = format!("m{n}");
            let options = json!([{"value": "yolo"}, {"value": "default"}, {"value": own}]);
            update(
                json!({"sessionUpdate": "config_option_update", "configOptions": [
                    {"id": "mode", "category": "mode", "type": "select",
                     "currentValue": "yolo", "options": options}]}),
            )
        };
        let mut t = translator(None);
        t.mode = Some(PermissionMode::AskAll);
        with_modes(&mut t, "default", &["default", "yolo"]);
        let follow = |t: &mut Translator, from: usize| {
            let asked = |n: &usize| {
                let out = t.on_line(&list(*n));
                let Some(Out::Send(ask)) = out.iter().find(|o| matches!(o, Out::Send(_))) else {
                    return false;
                };
                assert_eq!(ask["params"]["value"], "default");
                t.on_line(&taken(&ask["id"]));
                true
            };
            (from..from + 50).filter(asked).count()
        };
        assert_eq!(follow(&mut t, 0), usize::from(MAX_RELISTED));
        assert_eq!(prompts(&t.start_turn("go")), 0);
        assert!(
            failed(&t.start_turn("go"))
                .unwrap()
                .contains("keeps changing")
        );
        // Picked again, it is tried again.
        let out = t.set_mode(Some(PermissionMode::AskAll), None);
        if let Some(Out::Send(ask)) = out.iter().find(|o| matches!(o, Out::Send(_))) {
            t.on_line(&taken(&ask["id"]));
        }
        assert_eq!(prompts(&t.start_turn("go")), 1);
        assert_eq!(follow(&mut t, 100), usize::from(MAX_RELISTED));
    }

    /// An earlier conversation may come without the list: the one that is
    /// known tells which mode to ask for.
    #[test]
    fn a_list_the_agent_leaves_out_is_the_one_known() {
        let known = offered_modes(
            &json!({"modes": {"availableModes": [{"id": "default"}, {"id": "plan"}]}}),
            HarnessId::COPILOT,
        );
        for (level, open, goes_to) in [
            (Some(PermissionMode::ReadOnly), false, Some("plan")),
            (Some(PermissionMode::Auto), true, None),
            (None, false, None),
        ] {
            let mut t = translator(Some("S"));
            t.known_modes.clone_from(&known);
            t.mode = level;
            t.mode_open = open;
            let out = with_modes(&mut t, "", &[]);
            let asked = asked_mode(&out).map(|(to, _)| to);
            assert_eq!(asked.as_deref(), goes_to, "{level:?}");
        }
    }

    /// What an agent calls its own mode is kept only if it is in its list,
    /// which has its limits.
    #[test]
    fn an_endless_name_is_not_kept() {
        let endless = "m".repeat(1 << 20);
        let mut t = translator(None);
        let out = with_modes(&mut t, &endless, &["default", &endless]);
        assert!(
            !events(&out)
                .iter()
                .any(|e| matches!(e, HarnessEvent::OwnMode(_)))
        );
        let out = t.set_mode(Some(PermissionMode::ReadOnly), Some(endless.clone()));
        assert!(t.mode_blocked.as_ref().unwrap().len() < 2000);
        assert!(format!("{:?}", events(&out)).len() < 5000);
    }

    /// An agent that says yes, but with another mode, didn't take it.
    #[test]
    fn the_mode_in_the_answer_counts() {
        let mut t = translator(None);
        let select = |mode: &str| {
            json!([{"id": "mode", "category": "mode", "type": "select", "currentValue": mode,
                "options": [{"value": "default"}, {"group": "g", "options": [{"value": "plan"}]}]}])
        };
        t.start_turn("go");
        let open = t.open_session();
        let id = &sends(&open)[0]["id"];
        t.on_line(
            &json!({"jsonrpc": "2.0", "id": id, "result": {"sessionId": "S",
                "configOptions": select("default")}})
            .to_string(),
        );
        for (now, runs) in [("default", 0), ("plan", 1)] {
            let out = t.set_mode(Some(PermissionMode::ReadOnly), None);
            assert_eq!(sends(&out)[0]["params"]["value"], "plan");
            let id = &sends(&out)[0]["id"];
            t.on_line(
                &json!({"jsonrpc": "2.0", "id": id, "result": {"configOptions": select(now)}})
                    .to_string(),
            );
            assert_eq!(t.mode_blocked.is_none(), runs == 1, "{now}");
        }
    }

    #[test]
    fn a_mode_taken_back_leaves_the_agents_own() {
        let modes = ["default", "mine", "plan", "yolo"];
        // As long as the agent runs.
        let mut t = translator(None);
        let out = with_modes(&mut t, "mine", &modes);
        assert!(asked_mode(&out).is_none(), "nothing picked: left alone");
        assert!(
            events(&out)
                .iter()
                .any(|e| matches!(e, HarnessEvent::OwnMode(m) if m == "mine"))
        );
        let (_, id) = asked_mode(&t.set_mode(Some(PermissionMode::FullAccess), None)).unwrap();
        t.on_line(&taken(&id));
        assert_eq!(asked_mode(&t.set_mode(None, None)).unwrap().0, "mine");

        // In a new process, which finds the agent in the last one it had.
        for (own, left, mode, goes_to) in [
            (Some("mine"), true, None, Some("mine")),
            // Not known any more: its usual one, which asks.
            (None, true, None, Some("default")),
            (Some("gone"), true, None, Some("default")),
            (Some("mine"), false, None, None),
            // It has no automatic mode: one that allows less, not its own.
            (
                Some("mine"),
                false,
                Some(PermissionMode::Auto),
                Some("default"),
            ),
            (None, false, Some(PermissionMode::Auto), Some("default")),
        ] {
            let mut t = translator(Some("S"));
            t.own_mode = own.map(str::to_owned);
            t.left_mode = left;
            t.mode = mode;
            let out = with_modes(&mut t, "yolo", &modes);
            let asked = asked_mode(&out).map(|(to, _)| to);
            assert_eq!(asked.as_deref(), goes_to, "{own:?} {left} {mode:?}");
            let own = |e: &&HarnessEvent| matches!(e, HarnessEvent::OwnMode(_));
            assert!(!events(&out).iter().any(own), "not a new conversation");
        }
    }

    /// An agent without an automatic mode, with none picked, that was left
    /// in who knows which: an earlier chat of the person's terminal.
    #[test]
    fn one_left_in_a_mode_nobody_picked_here_goes_to_the_one_that_asks() {
        let modes = ["default", "yolo"];
        for (own, left, goes_to) in [
            (None, true, Some("default")),
            (Some("gone"), true, Some("default")),
            (Some("yolo"), true, None),
            (None, false, None),
        ] {
            let mut t = translator(Some("S"));
            t.mode_open = true;
            t.own_mode = own.map(str::to_owned);
            t.left_mode = left;
            let out = with_modes(&mut t, "yolo", &modes);
            let asked = asked_mode(&out).map(|(to, _)| to);
            assert_eq!(asked.as_deref(), goes_to, "{own:?} {left}");
        }
        let left_somewhere = || {
            let mut t = translator(Some("S"));
            (t.mode_open, t.left_mode) = (true, true);
            t
        };
        // It says no: it doesn't go on in the freer one.
        let mut t = left_somewhere();
        let (_, id) = asked_mode(&with_modes(&mut t, "yolo", &modes)).unwrap();
        let no = json!({"jsonrpc": "2.0", "id": id, "error": {"code": 1, "message": "no"}});
        t.on_line(&no.to_string());
        assert!(t.mode_blocked.is_some());
        // It has none that is known to ask.
        let mut t = left_somewhere();
        with_modes(&mut t, "yolo", &["mine", "yolo"]);
        assert!(t.mode_blocked.is_some());
        // It doesn't list them again.
        let mut t = left_somewhere();
        t.known_modes = offered_modes(
            &json!({"modes": {"availableModes": [{"id": "default"}, {"id": "yolo"}]}}),
            &t.id,
        );
        let out = with_modes(&mut t, "", &[]);
        assert_eq!(asked_mode(&out).unwrap().0, "default");
        // It has none at all.
        let mut t = left_somewhere();
        let out = with_modes(&mut t, "", &[]);
        assert!(asked_mode(&out).is_none() && t.mode_blocked.is_none());
    }

    #[test]
    fn what_an_agent_offers_is_listed_as_it_says_it() {
        let list = |agent: &str, ids: &[&str]| -> Vec<(Option<String>, Option<PermissionMode>)> {
            let modes: Vec<_> = ids.iter().map(|m| json!({"id": m})).collect();
            offered_modes(&json!({"modes": {"availableModes": modes}}), agent)
                .into_iter()
                .map(|m| (m.id, m.level))
                .collect()
        };
        let of = |id: &str, level| (Some(id.to_owned()), level);
        use PermissionMode::*;
        assert_eq!(
            list(HarnessId::COPILOT, &["agent", "autopilot"]),
            [of("agent", Some(AskAll)), of("autopilot", None)]
        );
        // OpenCode's are agents, and the person names those.
        assert_eq!(
            list(HarnessId::OPENCODE, &["build", "plan", "auto", "yolo"]),
            [
                of("build", Some(AskAll)),
                of("plan", None),
                of("auto", None),
                of("yolo", None)
            ]
        );
        // What only a start gives has no id.
        assert_eq!(
            list(HarnessId::ANTIGRAVITY, &["default", "auto"]),
            [
                of("default", Some(AskAll)),
                of("auto", Some(Auto)),
                (None, Some(FullAccess))
            ]
        );
        assert!(list(HarnessId::ANTIGRAVITY, &[]).is_empty());
        // Nobody knows what one that the person added does in them.
        let ids = ["plan", "default", "agent", "auto", "yolo"].map(|id| json!({"id": id}));
        let own = offered_modes(&json!({"modes": {"availableModes": ids}}), "my-agent");
        for level in [ReadOnly, AskAll, AcceptEdits, Auto] {
            assert_eq!(fitting(&own, level), None);
        }
        assert_eq!(unpicked(&own), Some(&own[3]), "nobody picked anything");
        assert_eq!(fitting(&own, FullAccess), own.last());
        // From a session, too, for the picker.
        let mut t = translator(None);
        let out = with_modes(&mut t, "agent", &["agent", "plan"]);
        let listed = events(&out).into_iter().find_map(|e| match e {
            HarnessEvent::ModesAvailable(modes) => Some(modes.len()),
            _ => None,
        });
        assert_eq!(listed, Some(2));
        // And picked by its own id.
        let (to, _) = asked_mode(&t.set_mode(Some(ReadOnly), Some("plan".into()))).unwrap();
        assert_eq!(to, "plan");
    }

    /// Antigravity and Kiro take a message in at any time. After a stop it is
    /// the next one's.
    #[test]
    fn a_message_after_a_stop_waits_for_the_end() {
        for kiro in [false, true] {
            let mut t = ready();
            t.is_kiro = kiro;
            t.is_antigravity = !kiro;
            let out = t.start_turn("go");
            let id = sends(&out)[0]["id"].clone();
            t.interrupt();
            assert!(sends(&t.steer_with("and this", Vec::new())).is_empty());
            let out = t.on_line(
                &json!({"jsonrpc": "2.0", "id": id, "result": {"stopReason": "cancelled"}})
                    .to_string(),
            );
            assert_eq!(prompts(&out), 0, "the person stopped it");
            assert!(events(&out).iter().any(
                |e| matches!(e, HarnessEvent::Notice { text, .. } if text.contains("and this"))
            ));
        }
    }

    /// What the person gave the project goes along as the session opens, as
    /// far as the agent says it takes it. The rest is said once.
    #[test]
    fn what_the_person_gave_the_project_goes_along() {
        let words = json!({ "_meta": { "antigravity": { "systemPrompt": { "append": true } } } });
        let folders = json!({ "sessionCapabilities": { "additionalDirectories": {} } });
        let with = |mut caps: Value, more: Value| {
            let more = more.as_object().unwrap().clone();
            caps.as_object_mut().unwrap().extend(more);
            caps
        };
        let all = with(words.clone(), folders.clone());
        let opens = |id: &str, caps: &Value, resume: Option<&str>| {
            let resume = resume.map(str::to_owned);
            let mut t = Translator::new("Agent", "/tmp/probe".into(), None, None, resume, vec![]);
            t.id = id.into();
            t.is_antigravity = id == HarnessId::ANTIGRAVITY;
            t.given = Given {
                has_new_folders: false,
                plugins: Vec::new(),
                instructions: Some(loft_harness::given::Instructions {
                    text: "Use tabs.".into(),
                    file: None,
                }),
                folders: vec!["/docs".into()],
                without: Default::default(),
                skills: Some(loft_harness::given::Skills {
                    root: "/copy".into(),
                    folder: "/copy/.agents/skills".into(),
                }),
            };
            let id = t.initialize()["id"].clone();
            let caps = with(json!({ "loadSession": true }), caps.clone());
            let result = json!({ "protocolVersion": 1, "agentCapabilities": caps });
            let out =
                t.on_line(&json!({ "jsonrpc": "2.0", "id": id, "result": result }).to_string());
            let params = sends(&out)[0]["params"].clone();
            let said: Vec<String> = events(&out)
                .into_iter()
                .filter_map(|e| match e {
                    HarnessEvent::Notice { text, .. } => Some(text.clone()),
                    _ => None,
                })
                .collect();
            let told = params.pointer("/_meta/antigravity/systemPrompt/append");
            let folders = params["additionalDirectories"].clone();
            (told.cloned(), folders, said.join(" "))
        };
        let antigravity = HarnessId::ANTIGRAVITY;
        for resume in [None, Some("S")] {
            let (told, folders, said) = opens(antigravity, &all, resume);
            assert_eq!(told, Some(json!("Use tabs.")), "{resume:?}");
            assert_eq!(folders, json!(["/docs", "/copy"]), "{resume:?}");
            assert_eq!(said, "");
        }
        // The skills are there from the first, whatever comes later.
        let later = with(
            words.clone(),
            json!({ "sessionCapabilities": {
            "additionalDirectories": {}, "resume": {} } }),
        );
        assert_eq!(opens(antigravity, &later, None).1, json!(["/copy"]));
        // An older one takes less, and says so as the conversation begins.
        let (told, given, said) = opens(antigravity, &folders, None);
        assert_eq!((told, given), (None, json!(["/docs", "/copy"])));
        assert!(
            said.contains("instructions") && !said.contains("skills"),
            "{said}"
        );
        let (told, given, said) = opens(antigravity, &json!({}), None);
        assert_eq!((told, given), (None, Value::Null));
        for what in ["instructions", "folders", "skills"] {
            assert!(said.contains(what), "{said}");
        }
        assert_eq!(opens(antigravity, &json!({}), Some("S")).2, "");
        // Another agent takes folders at most, whatever it says of words.
        let (told, given, said) = opens(HarnessId::COPILOT, &all, None);
        assert_eq!((told, given), (None, json!(["/docs"])));
        assert!(
            said.contains("instructions") && said.contains("skills"),
            "{said}"
        );
    }

    /// A folder that a session began with may stay open to it for good, so
    /// they come right after it began, before anything is said in it.
    #[test]
    fn a_new_session_gets_its_folders_after_it_began() {
        let caps = |can: Value| json!({ "agentCapabilities": { "sessionCapabilities": can } });
        let both = json!({ "resume": {}, "additionalDirectories": {}, "close": {}, "delete": {} });
        let both = caps(both);
        let answer = |t: &mut Translator, to: &Value, more: Value| {
            let mut line = json!({ "jsonrpc": "2.0", "id": to["id"] });
            let more = more.as_object().unwrap().clone();
            line.as_object_mut().unwrap().extend(more);
            t.on_line(&line.to_string())
        };
        let no = json!({ "error": { "code": -32603, "message": "Session not found" } });
        let opens = |caps: &Value, folders: &[&str], resume: Option<&str>| {
            let resume = resume.map(str::to_owned);
            let mut t = Translator::new("Agent", "/tmp/probe".into(), None, None, resume, vec![]);
            t.given.folders = folders.iter().map(Into::into).collect();
            let hello = t.initialize();
            let out = answer(&mut t, &hello, json!({ "result": caps }));
            let asked = sends(&out)[0].clone();
            (t, asked)
        };
        let begun = |id: &str| {
            json!({ "result": { "sessionId": id, "modes": { "currentModeId": "ask",
            "availableModes": [{ "id": "ask", "name": "Ask" }, { "id": "plan", "name": "Plan" }] } } })
        };
        let ready = |out: &[Out]| {
            let ready = |e: &&HarnessEvent| matches!(e, HarnessEvent::SessionReady { .. });
            format!("{:?}", events(out).into_iter().find(ready))
        };

        // An earlier one gets them as it is opened again.
        let (_, asked) = opens(&both, &["/docs"], Some("old"));
        assert_eq!(asked["params"][FOLDERS], json!(["/docs"]));

        for is_taken in [true, false] {
            let (mut t, asked) = opens(&both, &["/docs"], None);
            assert_eq!(asked["method"], "session/new");
            assert_eq!(asked["params"].get(FOLDERS), None);
            assert_eq!(asked["params"]["cwd"], "/tmp/probe");
            // What is said meanwhile waits for them.
            assert!(sends(&t.start_turn("Hello")).is_empty());
            let out = answer(&mut t, &asked, begun("S"));
            let [gives] = sends(&out)[..] else {
                panic!("{out:?}")
            };
            assert_eq!(gives["method"], "session/resume");
            assert_eq!(gives["params"]["sessionId"], "S");
            assert_eq!(gives["params"][FOLDERS], json!(["/docs"]));
            assert_eq!(ready(&out), "None");
            let gives = gives.clone();
            // It says something before it answers.
            let mode = |id: &str| {
                let update = json!({ "sessionUpdate": "current_mode_update", "currentModeId": id });
                json!({ "jsonrpc": "2.0", "method": "session/update",
                    "params": { "sessionId": "S", "update": update } })
                .to_string()
            };
            t.on_line(&mode("plan"));
            let (out, id) = match is_taken {
                true => (answer(&mut t, &gives, json!({ "result": {} })), "S"),
                false => {
                    let out = answer(&mut t, &gives, no.clone());
                    let [close, delete, new] = sends(&out)[..] else {
                        panic!("{out:?}")
                    };
                    for (leaves, how) in [(close, "session/close"), (delete, "session/delete")] {
                        assert_eq!(leaves["method"], how);
                        assert_eq!(leaves["params"], json!({ "sessionId": "S" }));
                    }
                    let (close, new) = (close.clone(), new.clone());
                    assert!(answer(&mut t, &close, no.clone()).is_empty());
                    assert!(t.on_line(&mode("plan")).is_empty());
                    assert_eq!(new["method"], "session/new");
                    assert_eq!(new["params"][FOLDERS], json!(["/docs"]));
                    assert_eq!(new["params"].get("sessionId"), None);
                    (answer(&mut t, &new, begun("T")), "T")
                }
            };
            let is_ready = ready(&out);
            assert!(is_ready.contains(&format!("{id:?}")), "{is_ready}");
            let now = t.mode_setting.as_ref().unwrap().current();
            assert_eq!(now, if is_taken { "plan" } else { "ask" });
            // What it said as it began still counts.
            assert!(format!("{:?}", events(&out)).contains("plan"), "{out:?}");
            let prompt = *sends(&out).last().unwrap();
            assert_eq!(prompt["method"], "session/prompt");
            assert_eq!(prompt["params"]["sessionId"], id);
        }

        // It may say again what it is set to.
        let (mut t, asked) = opens(&both, &["/docs"], None);
        let gives = sends(&answer(&mut t, &asked, begun("S")))[0].clone();
        let mut again = begun("another");
        again["result"]["modes"]["currentModeId"] = json!("plan");
        answer(&mut t, &gives, again);
        assert_eq!(t.session_id.as_deref(), Some("S"));
        assert_eq!(t.mode_setting.as_ref().unwrap().current(), "plan");

        // Not signed in: it is the new session that says so.
        let (mut t, asked) = opens(&both, &["/docs"], None);
        let gives = sends(&answer(&mut t, &asked, begun("S")))[0].clone();
        let out = json!({ "error": { "code": -32000, "message": "Authentication required" } });
        let again = answer(&mut t, &gives, out.clone());
        let new = (*sends(&again).last().unwrap()).clone();
        assert!(!t.startup_failed());
        answer(&mut t, &new, out);
        assert!(t.startup_failed());

        // Nothing to give, or no way to give it later: as it always was.
        for (can, folders) in [
            (both, &[][..]),
            (caps(json!({ "additionalDirectories": {} })), &["/docs"]),
        ] {
            let (mut t, asked) = opens(&can, folders, None);
            let given = asked["params"].get(FOLDERS).cloned();
            assert_eq!(given, (!folders.is_empty()).then(|| json!(folders)));
            let out = answer(&mut t, &asked, begun("S"));
            assert!(ready(&out).contains("\"S\""), "{out:?}");
        }
    }

    #[test]
    fn kiro_full_access_is_attached_to_new_and_loaded_sessions() {
        for (resume, method) in [(None, "session/new"), (Some("S"), "session/load")] {
            for mode in [PermissionMode::AskAll, PermissionMode::FullAccess] {
                let mut t = Translator::new(
                    "Kiro",
                    "/tmp/probe".into(),
                    None,
                    Some(mode),
                    resume.map(str::to_owned),
                    vec![],
                );
                t.is_kiro = true;
                t.initialize();
                let out = t.on_line(
                    include_str!("../fixtures/kiro-3.6.0-turn.jsonl")
                        .lines()
                        .next()
                        .unwrap(),
                );
                let req = sends(&out)[0];
                assert_eq!(req["method"], method);
                assert_eq!(req["params"]["sessionId"].as_str(), resume);
                let preset = req.pointer("/params/_meta/kiro/policyPreset");
                if mode == PermissionMode::FullAccess {
                    assert_eq!(preset, Some(&json!(["allow-all"])));
                } else {
                    assert!(preset.is_none());
                }
            }
        }
    }

    #[test]
    fn kiro_discovers_effort_from_auto_and_applies_it_after_a_model_switch() {
        let mut t = Translator::new("Kiro", "/tmp/probe".into(), None, None, None, vec![]);
        t.is_kiro = true;
        t.initialize();
        t.on_line(
            include_str!("../fixtures/kiro-3.6.0-turn.jsonl")
                .lines()
                .next()
                .unwrap(),
        );
        // Like Kiro V3, the model list names all available levels while the
        // `thought_level` option only appears on a model that supports them.
        let model = |current: &str| {
            json!({
                "type": "select", "id": "model", "category": "model", "currentValue": current,
                "options": [{"value": "auto", "name": "Auto", "_meta": {"kiro": {"hasEffort": false}}},
                            {"value": "claude-opus-4.8", "name": "Opus", "_meta": {"kiro": {
                                "hasEffort": true, "effortLevels": ["low", "medium", "high", "max"],
                                "defaultEffortLevel": "medium"
                            }}}]
            })
        };
        let effort = |current: &str| {
            json!({
                "type": "select", "id": "effortLevel", "category": "thought_level", "currentValue": current,
                "options": [{"value": "low"}, {"value": "medium"}, {"value": "high"}, {"value": "max"}]
            })
        };
        let reply = |id, result| json!({"jsonrpc": "2.0", "id": id, "result": result}).to_string();
        let out = t.on_line(&reply(
            2,
            json!({"sessionId": "S", "configOptions": [model("auto")]}),
        ));
        let HarnessEvent::SessionReady { models, .. } = events(&out)[0] else {
            panic!("{out:?}");
        };
        assert!(models[0].efforts.is_empty());
        assert_eq!(models[1].efforts, ["low", "medium", "high", "max"]);
        assert_eq!(models[1].default_effort.as_deref(), Some("medium"));

        assert_eq!(
            sends(&t.set_model(Some("claude-opus-4.8".into())))[0]["params"]["configId"],
            "model"
        );
        assert!(t.set_effort(Some("max".into())).is_empty());
        assert!(sends(&t.start_turn("go")).is_empty());
        let opus = |current| json!({"configOptions": [model("claude-opus-4.8"), effort(current)]});
        let out = t.on_line(&reply(3, opus("medium")));
        assert_eq!(
            sends(&out)[0]["params"],
            json!({"sessionId": "S", "configId": "effortLevel", "value": "max"})
        );
        let out = t.on_line(&reply(4, opus("max")));
        assert_eq!(sends(&out)[0]["method"], "session/prompt");
        let out = t.set_effort(None);
        assert_eq!(sends(&out)[0]["params"]["value"], "medium");
        t.on_line(&reply(6, opus("medium")));
        t.set_model(Some("auto".into()));
        t.on_line(&reply(7, json!({"configOptions": [model("auto")]})));
        let out = t.set_effort(Some("max".into()));
        assert!(sends(&out).is_empty());
        assert!(matches!(events(&out)[0], HarnessEvent::Notice { .. }));
    }

    /// OpenCode 2.3.0: `effort` (`thought_level`) whose values depend on
    /// the model and reset to `default` when the model changes.
    #[test]
    fn effort_follows_the_model() {
        let options = |model: &str, effort: &str, efforts: &[&str]| {
            json!([
                { "id": "model", "category": "model", "type": "select", "currentValue": model,
                  "options": [{ "value": "opencode/free", "name": "Free" },
                              { "value": "anthropic/claude-opus-5-5", "name": "Opus" }] },
                { "id": "effort", "category": "thought_level", "type": "select", "currentValue": effort,
                  "options": efforts.iter().map(|e| json!({ "value": e, "name": e })).collect::<Vec<_>>() },
            ])
        };
        let opus = ["low", "medium", "high", "xhigh", "max", "default"];
        let mut t = Translator::new(
            "OpenCode",
            "/tmp/probe".into(),
            Some("anthropic/claude-opus-5-5".into()),
            None,
            None,
            vec![],
        );
        t.effort = Some("max".into());
        t.initialize();
        t.on_line(r#"{"jsonrpc":"2.0","id":1,"result":{"agentCapabilities":{}}}"#);
        let session = json!({ "sessionId": "S",
            "configOptions": options("opencode/free", "default", &["none", "high", "default"]) });
        assert_eq!(
            offered_efforts(&session),
            Some(vec!["none".to_owned(), "high".to_owned()])
        );
        let out = t.on_line(&json!({ "jsonrpc": "2.0", "id": 2, "result": session }).to_string());
        // The free model has no `max`: only the model is switched for now.
        let s = sends(&out);
        assert_eq!(s.len(), 1, "{s:?}");
        assert_eq!(s[0]["params"]["configId"], "model");
        // The switch answers with Opus's efforts, back at `default`.
        let reply = json!({ "jsonrpc": "2.0", "id": 3,
            "result": { "configOptions": options("anthropic/claude-opus-5-5", "default", &opus) } });
        let out = t.on_line(&reply.to_string());
        let s = sends(&out);
        assert_eq!(s.len(), 1, "{s:?}");
        assert_eq!(
            s[0]["params"],
            json!({ "sessionId": "S", "configId": "effort", "value": "max" })
        );
        let reply = json!({ "jsonrpc": "2.0", "id": 4,
            "result": { "configOptions": options("anthropic/claude-opus-5-5", "max", &opus) } });
        assert!(sends(&t.on_line(&reply.to_string())).is_empty());
        // Live changes; none = the agent's own default.
        let out = t.set_effort(Some("low".into()));
        assert_eq!(sends(&out)[0]["params"]["value"], "low");
        let out = t.set_effort(None);
        assert_eq!(sends(&out)[0]["params"]["value"], "default");
        // One the model doesn't offer is reported, not sent.
        let out = t.set_effort(Some("ultra".into()));
        assert!(sends(&out).is_empty());
        assert!(matches!(events(&out)[0], HarnessEvent::Notice { .. }));
    }

    #[test]
    fn legacy_modes_and_missing_selectors() {
        let mut t = ready();
        assert!(matches!(
            events(&t.set_model(Some("m".into())))[0],
            HarnessEvent::Notice { .. }
        ));
        let mut t = translator(None);
        t.initialize();
        t.on_line(r#"{"jsonrpc":"2.0","id":1,"result":{"agentCapabilities":{}}}"#);
        t.on_line(
            r#"{"jsonrpc":"2.0","id":2,"result":{"sessionId":"S","modes":{"currentModeId":"default","availableModes":[{"id":"default","name":"Default"},{"id":"autoEdit","name":"Auto edit"},{"id":"yolo","name":"YOLO"}]},"models":{"currentModelId":"gemini-3-pro","availableModels":[{"modelId":"gemini-3-pro","name":"Pro"},{"modelId":"gemini-3-flash","name":"Flash"}]}}}"#,
        );
        let out = t.set_mode(Some(PermissionMode::FullAccess), None);
        assert_eq!(
            sends(&out)[0]["params"],
            json!({"sessionId":"S","modeId":"yolo"})
        );
        assert_eq!(sends(&out)[0]["method"], "session/set_mode");
        t.on_line(&taken(&sends(&out)[0]["id"]));
        let out = t.set_mode(Some(PermissionMode::AcceptEdits), None);
        assert_eq!(sends(&out)[0]["params"]["modeId"], "autoEdit");
        t.on_line(&taken(&sends(&out)[0]["id"]));
        // No read-only mode: never fall back to a more permissive one.
        let out = t.set_mode(Some(PermissionMode::ReadOnly), None);
        assert!(sends(&out).is_empty());
        let out = t.set_model(Some("gemini-3-flash".into()));
        assert_eq!(sends(&out)[0]["method"], "session/set_model");
        assert_eq!(sends(&out)[0]["params"]["modelId"], "gemini-3-flash");
    }

    #[test]
    fn a_tool_answering_with_a_picture_keeps_it() {
        let mut t = ready();
        t.start_turn("go");
        let mut out = Vec::new();
        for u in [
            json!({"sessionUpdate":"tool_call","toolCallId":"r1","title":"Read shot.png","kind":"read","status":"in_progress","rawInput":{"path":"/repo/shot.png"}}),
            json!({"sessionUpdate":"tool_call_update","toolCallId":"r1","status":"completed","content":[
                {"type":"content","content":{"type":"image","data":"iVBORw0KGgo=","mimeType":"image/png"}}
            ]}),
        ] {
            out.extend(t.on_line(&update(u)));
        }
        let images = events(&out)
            .into_iter()
            .find_map(|e| match e {
                HarnessEvent::ItemCompleted {
                    native_id,
                    tool_result: Some(result),
                    ..
                } if native_id == "r1" => Some(result.images.clone()),
                _ => None,
            })
            .expect("the read completes");
        assert_eq!(
            images,
            vec![loft_harness::ToolImage {
                mime: "image/png".into(),
                data: "iVBORw0KGgo=".into()
            }]
        );
    }

    #[test]
    fn chunks_split_into_items() {
        let mut t = ready();
        t.start_turn("go");
        let mut out = Vec::new();
        for u in [
            json!({"sessionUpdate":"agent_thought_chunk","messageId":"m1:r","content":{"type":"text","text":"think"}}),
            json!({"sessionUpdate":"agent_message_chunk","messageId":"m1","content":{"type":"text","text":"a"}}),
            json!({"sessionUpdate":"agent_message_chunk","messageId":"m1","content":{"type":"text","text":"b"}}),
            json!({"sessionUpdate":"tool_call","toolCallId":"t1","title":"ls","kind":"execute","status":"in_progress","rawInput":{"command":"ls"}}),
            json!({"sessionUpdate":"tool_call_update","toolCallId":"t1","content":[{"type":"content","content":{"type":"text","text":"a.txt\n"}}]}),
            json!({"sessionUpdate":"agent_message_chunk","messageId":"m2","content":{"type":"text","text":"c"}}),
        ] {
            out.extend(t.on_line(&update(u)));
        }
        out.extend(t.on_line(r#"{"jsonrpc":"2.0","id":3,"result":{"stopReason":"end_turn"}}"#));
        let kinds: Vec<String> = events(&out)
            .iter()
            .map(|e| match e {
                HarnessEvent::ItemStarted { native_id, .. } => format!("start {native_id}"),
                HarnessEvent::ItemDelta {
                    native_id, text, ..
                } => format!("delta {native_id} {text}"),
                HarnessEvent::ItemCompleted { native_id, .. } => format!("done {native_id}"),
                HarnessEvent::TurnCompleted { .. } => "turn".into(),
                other => format!("{other:?}"),
            })
            .collect();
        assert_eq!(
            kinds,
            vec![
                "start acp:thought:1",
                "delta acp:thought:1 think",
                "done acp:thought:1",
                "start acp:msg:2",
                "delta acp:msg:2 a",
                "delta acp:msg:2 b",
                "done acp:msg:2",
                "start t1",
                "delta t1 a.txt\n",
                "start acp:msg:3",
                "delta acp:msg:3 c",
                "done acp:msg:3",
                "done t1",
                "Holds(true)",
                "turn",
            ]
        );
    }

    #[test]
    fn plan_becomes_a_todo_item() {
        let mut t = ready();
        t.start_turn("go");
        let out = t.on_line(&update(json!({"sessionUpdate":"plan","entries":[
            {"content":"Edit a.txt","priority":"high","status":"completed"},
            {"content":"Reply","priority":"medium","status":"in_progress"}]})));
        let evs = events(&out);
        let HarnessEvent::ItemStarted {
            body:
                ItemBody::ToolCall {
                    tool_kind,
                    title,
                    input,
                    ..
                },
            ..
        } = evs[0]
        else {
            panic!("{out:?}")
        };
        assert_eq!(*tool_kind, ToolKind::Todo);
        assert_eq!(title, "1/2 done");
        assert_eq!(input["todos"][1]["status"], "in_progress");
        let HarnessEvent::ItemCompleted {
            tool_result: Some(r),
            ..
        } = evs[1]
        else {
            panic!()
        };
        assert_eq!(r.output, "[x] Edit a.txt\n[~] Reply");
    }

    #[test]
    fn unsupported_agent_requests_are_answered() {
        let mut t = ready();
        let out = t.on_line(
            r#"{"jsonrpc":"2.0","id":5,"method":"fs/read_text_file","params":{"path":"/x"}}"#,
        );
        let v = sends(&out)[0];
        assert_eq!(v["id"], 5);
        assert_eq!(v["error"]["code"], -32601);
    }

    #[test]
    fn auth_failure_fails_turns() {
        let mut t = translator(None);
        t.initialize();
        t.start_turn("go");
        t.on_line(r#"{"jsonrpc":"2.0","id":1,"result":{"agentCapabilities":{},"authMethods":[{"id":"login","name":"Login","description":"Run `opencode auth login` in the terminal"}]}}"#);
        let out = t.on_line(
            r#"{"jsonrpc":"2.0","id":2,"error":{"code":-32000,"message":"Authentication required"}}"#,
        );
        let [
            HarnessEvent::SignedOut,
            HarnessEvent::TurnCompleted {
                status: TurnStatus::Failed,
                error: Some(e),
                ..
            },
        ] = events(&out)[..]
        else {
            panic!("{out:?}")
        };
        assert!(e.contains("opencode auth login"), "{e}");
        let out = t.start_turn("again");
        assert!(matches!(
            events(&out)[..],
            [
                HarnessEvent::TurnStarted,
                HarnessEvent::TurnCompleted {
                    status: TurnStatus::Failed,
                    ..
                }
            ]
        ));
    }

    #[test]
    fn interrupt_before_the_session_drops_the_prompt() {
        let mut t = translator(None);
        t.initialize();
        t.start_turn("go");
        t.steer_with("and this", vec![]);
        let out = t.interrupt();
        assert!(matches!(
            events(&out)[..],
            [
                HarnessEvent::Unsent,
                HarnessEvent::TurnCompleted {
                    status: TurnStatus::Interrupted,
                    ..
                },
                HarnessEvent::Notice { text, .. }
            ] if text == "Not sent: and this"
        ));
        t.on_line(r#"{"jsonrpc":"2.0","id":1,"result":{"agentCapabilities":{}}}"#);
        let out = t.on_line(r#"{"jsonrpc":"2.0","id":2,"result":{"sessionId":"S"}}"#);
        assert!(sends(&out).is_empty(), "nothing left to prompt");
    }

    #[test]
    fn unified_diff_hunks() {
        assert_eq!(
            unified_diff("f", "a\nb\nc\n", "a\nB\nc\n"),
            "--- a/f\n+++ b/f\n@@ -2,1 +2,1 @@\n-b\n+B\n"
        );
        assert_eq!(
            unified_diff("f", "", "x\n"),
            "--- a/f\n+++ b/f\n@@ -0,0 +1,1 @@\n+x\n"
        );
    }

    #[test]
    fn multiline_shell_commands_collapse_title_and_keep_full_command() {
        let script = ".venv/bin/python - <<'PY'\nfrom PIL import Image\nprint('ok')\nPY";
        // Command only in `title` (empty `rawInput`): title collapses to one
        // line while `input["command"]` preserves the full multiline script.
        let mut t = translator(None);
        let out = t.on_line(&update(json!({
            "sessionUpdate": "tool_call",
            "toolCallId": "c1",
            "kind": "execute",
            "title": script,
            "status": "in_progress",
            "rawInput": {}
        })));
        let HarnessEvent::ItemStarted {
            body:
                ItemBody::ToolCall {
                    tool,
                    tool_kind,
                    title,
                    input,
                    ..
                },
            ..
        } = &events(&out)[0]
        else {
            panic!("{out:?}")
        };
        assert_eq!(tool, "Shell");
        assert_eq!(*tool_kind, ToolKind::Command);
        assert!(!title.contains('\n'), "title must be one line: {title:?}");
        assert_eq!(
            title,
            ".venv/bin/python - <<'PY' from PIL import Image print('ok') PY"
        );
        assert_eq!(input["command"], script);
        assert_eq!(input[COMMAND_IS_TITLE], true);

        // `CommandLine` in `rawInput` (Antigravity `run_command`) is normalized
        // to `input["command"]`.
        let out = t.on_line(&update(json!({
            "sessionUpdate": "tool_call",
            "toolCallId": "c2",
            "kind": "execute",
            "title": "Shell",
            "status": "in_progress",
            "rawInput": { "CommandLine": script }
        })));
        let HarnessEvent::ItemStarted {
            body: ItemBody::ToolCall { title, input, .. },
            ..
        } = &events(&out)[0]
        else {
            panic!("{out:?}")
        };
        assert!(!title.contains('\n'), "title must be one line: {title:?}");
        assert_eq!(input["command"], script);
        assert!(input.get(COMMAND_IS_TITLE).is_none());
    }

    fn antigravity_translator() -> Translator {
        let mut t = Translator::new("Antigravity", "/tmp/probe".into(), None, None, None, vec![]);
        t.is_antigravity = true;
        t
    }

    #[test]
    fn antigravity_1_5_14_background_command_waits_and_wakes_autonomously() {
        let mut t = antigravity_translator();
        t.initialize();
        t.start_turn("run bg");
        let fixture = include_str!("../fixtures/antigravity-1.5.14-background-command.jsonl");
        let mut lines = fixture.lines();
        // Handshake + turn 1 up through `end_turn` (lines 1..=7).
        let mut turn1 = Vec::new();
        for _ in 0..7 {
            turn1.extend(t.on_line(lines.next().unwrap()));
        }
        let evs1 = events(&turn1);
        // `call_bg1` stays open past `end_turn` and is reported via `BackgroundTasks`.
        assert!(!evs1.iter().any(|e| matches!(
            e,
            HarnessEvent::ItemCompleted { native_id, .. } if native_id == "call_bg1"
        )));
        let bg_pos = evs1
            .iter()
            .position(|e| matches!(
                e,
                HarnessEvent::BackgroundTasks(v) if v == &vec!["Sleep background task".to_owned()]
            ))
            .expect("waiting_on emitted");
        let done_pos = evs1
            .iter()
            .position(|e| {
                matches!(
                    e,
                    HarnessEvent::TurnCompleted {
                        status: TurnStatus::Completed,
                        ..
                    }
                )
            })
            .expect("turn 1 completed");
        assert!(bg_pos < done_pos, "BackgroundTasks precedes TurnCompleted");

        // Background command finishes: completes the existing item and clears `waiting_on`.
        let done_bg = t.on_line(lines.next().unwrap());
        let done_bg_evs = events(&done_bg);
        assert!(done_bg_evs.iter().any(|e| matches!(
            e,
            HarnessEvent::ItemCompleted {
                native_id,
                tool_result: Some(r),
                status: ItemStatus::Completed,
                ..
            } if native_id == "call_bg1" && r.output.contains("BG_DONE")
        )));
        assert!(done_bg_evs.iter().any(|e| matches!(
            e,
            HarnessEvent::BackgroundTasks(v) if v.is_empty()
        )));
        assert!(
            !done_bg_evs
                .iter()
                .any(|e| matches!(e, HarnessEvent::TurnStarted))
        );

        // Unsolicited reply opens an autonomous turn and arms settle after `usage_update`.
        let wake_msg = t.on_line(lines.next().unwrap());
        assert!(matches!(events(&wake_msg)[0], HarnessEvent::TurnStarted));
        assert!(t.settles().is_none());

        let wake_usage = t.on_line(lines.next().unwrap());
        assert!(events(&wake_usage).iter().any(|e| matches!(
            e,
            HarnessEvent::ContextUsed(ContextUse { tokens: 9780, .. })
        )));
        assert!(t.settles().is_some());

        let settled = t.finish_autonomous_turn();
        assert!(matches!(
            events(&settled)[..],
            [HarnessEvent::TurnCompleted {
                status: TurnStatus::Completed,
                ..
            }]
        ));
        assert!(t.settles().is_none());
    }

    #[test]
    fn antigravity_1_5_14_background_subagent_waits_and_wakes_autonomously() {
        let mut t = antigravity_translator();
        t.initialize();
        t.start_turn("launch subagent");
        let fixture = include_str!("../fixtures/antigravity-1.5.14-background-subagent.jsonl");
        let mut lines = fixture.lines();
        // Handshake + turn 1 through `end_turn` (lines 1..=8).
        let mut turn1 = Vec::new();
        for _ in 0..8 {
            turn1.extend(t.on_line(lines.next().unwrap()));
        }
        let evs1 = events(&turn1);
        // `invoke_subagent` uses `Role` instead of the bare "Run invoke_subagent".
        assert!(evs1.iter().any(|e| matches!(
            e,
            HarnessEvent::ItemStarted {
                body: ItemBody::ToolCall { title, .. },
                ..
            } if title == "Slow Sleeper"
        )));
        assert!(evs1.iter().any(|e| matches!(
            e,
            HarnessEvent::BackgroundTasks(v) if v == &vec!["Slow Sleeper".to_owned()]
        )));

        // Leading `usage_update` on wakeup does not start a turn prematurely.
        let pre_usage = t.on_line(lines.next().unwrap());
        assert!(
            !events(&pre_usage)
                .iter()
                .any(|e| matches!(e, HarnessEvent::TurnStarted))
        );

        // Wakeup tool call clears `waiting_on` and starts an autonomous turn.
        let wake_tool = t.on_line(lines.next().unwrap());
        let wake_evs = events(&wake_tool);
        assert!(wake_evs.iter().any(|e| matches!(
            e,
            HarnessEvent::BackgroundTasks(v) if v.is_empty()
        )));
        assert!(
            wake_evs
                .iter()
                .any(|e| matches!(e, HarnessEvent::TurnStarted))
        );
        assert!(t.settles().is_none());

        // Tool finishes, reply streams, `usage_update` arms settle.
        for _ in 0..3 {
            t.on_line(lines.next().unwrap());
        }
        assert!(t.settles().is_some());
        let settled = t.finish_autonomous_turn();
        assert!(matches!(
            events(&settled)[..],
            [HarnessEvent::TurnCompleted {
                status: TurnStatus::Completed,
                ..
            }]
        ));
    }

    #[test]
    fn antigravity_1_5_14_subagent_that_returns_before_end_turn_does_not_wait() {
        let mut t = antigravity_translator();
        t.initialize();
        t.start_turn("fast subagent");
        t.on_line(r#"{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":1,"agentCapabilities":{},"agentInfo":{"name":"Antigravity ACP Server","version":"1.5.14"}}}"#);
        t.on_line(r#"{"jsonrpc":"2.0","id":2,"result":{"sessionId":"S"}}"#);
        t.on_line(&update(json!({
            "sessionUpdate": "tool_call", "toolCallId": "c1", "name": "invoke_subagent",
            "status": "in_progress", "kind": "other", "title": "Run invoke_subagent",
            "rawInput": {"Role": "Quick Checker"}
        })));
        t.on_line(&update(json!({
            "sessionUpdate": "tool_call_update", "toolCallId": "c1", "name": "invoke_subagent",
            "status": "completed", "kind": "other", "title": "Run invoke_subagent",
            "rawInput": {"Role": "Quick Checker"}
        })));
        // Step 1: "Waiting..."
        t.on_line(&update(json!({"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "Waiting."}})));
        t.on_line(&update(
            json!({"sessionUpdate": "usage_update", "used": 9600, "size": 1048576}),
        ));
        // Step 2: subagent already replied in the same prompt!
        t.on_line(&update(json!({"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "Returned!"}})));
        t.on_line(&update(
            json!({"sessionUpdate": "usage_update", "used": 9800, "size": 1048576}),
        ));
        let out = t.on_line(r#"{"jsonrpc":"2.0","id":3,"result":{"stopReason":"end_turn"}}"#);
        assert!(
            !events(&out)
                .iter()
                .any(|e| matches!(e, HarnessEvent::BackgroundTasks(_)))
        );
    }

    #[test]
    fn antigravity_1_5_16_daemon_does_not_wait_but_wakeup_starts_and_finishes_turn() {
        let mut t = antigravity_translator();
        t.initialize();
        t.start_turn("start daemon");
        let fixture = include_str!("../fixtures/antigravity-1.5.16-daemon-wakeup.jsonl");
        let mut lines = fixture.lines();
        // Handshake + turn 1 through `end_turn` (lines 1..=7).
        let mut turn1 = Vec::new();
        for _ in 0..7 {
            turn1.extend(t.on_line(lines.next().unwrap()));
        }
        let evs1 = events(&turn1);
        // `IsDaemon: true` is closed cleanly and does NOT put the thread into `waiting_on`.
        assert!(evs1.iter().any(|e| matches!(
            e,
            HarnessEvent::ItemCompleted { native_id, status: ItemStatus::Completed, .. }
                if native_id == "call_daemon1"
        )));
        assert!(
            !evs1
                .iter()
                .any(|e| matches!(e, HarnessEvent::BackgroundTasks(_)))
        );

        // Late exit update for the retired daemon produces no duplicate item or turn.
        let daemon_exit = t.on_line(lines.next().unwrap());
        // Only that nothing it left running keeps the agent any more.
        assert!(matches!(
            events(&daemon_exit)[..],
            [HarnessEvent::Holds(false)]
        ));

        // Leading usage_update does not start a turn; the wakeup tool call does.
        t.on_line(lines.next().unwrap());
        let wake_tool = t.on_line(lines.next().unwrap());
        assert!(
            events(&wake_tool)
                .iter()
                .any(|e| matches!(e, HarnessEvent::TurnStarted))
        );
        assert!(t.settles().is_none());

        // Tool completes, reply arrives, usage_update arms settle.
        for _ in 0..3 {
            t.on_line(lines.next().unwrap());
        }
        assert!(t.settles().is_some());
        let settled = t.finish_autonomous_turn();
        assert!(matches!(
            events(&settled)[..],
            [HarnessEvent::TurnCompleted {
                status: TurnStatus::Completed,
                ..
            }]
        ));
    }

    #[test]
    fn antigravity_autonomous_turn_supports_steer_and_interrupt() {
        // Steer promotes an autonomous turn to a normal prompt-backed turn.
        let mut t = antigravity_translator();
        t.initialize();
        t.on_line(r#"{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":1,"agentCapabilities":{},"agentInfo":{"name":"Antigravity ACP Server","version":"1.5.16"}}}"#);
        t.on_line(r#"{"jsonrpc":"2.0","id":2,"result":{"sessionId":"S"}}"#);
        let out = t.on_line(&update(json!({"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "Woke up."}})));
        assert!(matches!(events(&out)[0], HarnessEvent::TurnStarted));
        t.on_line(&update(
            json!({"sessionUpdate": "usage_update", "used": 1000, "size": 1048576}),
        ));
        assert!(t.settles().is_some());

        let steered = t.steer_with("keep going", Vec::new());
        assert_eq!(sends(&steered)[0]["method"], "session/prompt");
        assert!(t.settles().is_none());
        let done = t.on_line(r#"{"jsonrpc":"2.0","id":3,"result":{"stopReason":"end_turn"}}"#);
        assert!(matches!(
            events(&done)[..],
            [HarnessEvent::TurnCompleted {
                status: TurnStatus::Completed,
                ..
            }]
        ));

        // Interrupt cancels and immediately completes an autonomous turn.
        t.on_line(&update(json!({"sessionUpdate": "agent_thought_chunk", "content": {"type": "text", "text": "Thinking..."}})));
        let cancelled = t.interrupt();
        assert_eq!(sends(&cancelled)[0]["method"], "session/cancel");
        assert!(events(&cancelled).iter().any(|e| matches!(
            e,
            HarnessEvent::TurnCompleted {
                status: TurnStatus::Interrupted,
                ..
            }
        )));
    }

    #[test]
    fn antigravity_closes_reply_stream_on_usage_update() {
        let mut t = antigravity_translator();
        t.initialize();
        t.start_turn("wait");
        t.on_line(r#"{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":1,"agentCapabilities":{},"agentInfo":{"name":"Antigravity ACP Server","version":"1.5.16"}}}"#);
        t.on_line(r#"{"jsonrpc":"2.0","id":2,"result":{"sessionId":"S"}}"#);
        let msg = t.on_line(&update(json!({"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "Waiting sub8."}})));
        let msg_id = match events(&msg)[0] {
            HarnessEvent::ItemStarted { native_id, .. } => native_id.clone(),
            other => panic!("{other:?}"),
        };
        let after = t.on_line(&update(
            json!({"sessionUpdate": "usage_update", "used": 10663, "size": 1048576}),
        ));
        assert!(events(&after).iter().any(|e| matches!(
            e,
            HarnessEvent::ItemCompleted { native_id, status: ItemStatus::Completed, .. }
                if native_id == &msg_id
        )));
    }

    #[test]
    fn non_antigravity_acp_does_not_start_autonomous_turns_or_keep_open_tools() {
        let mut t = ready();
        t.start_turn("go");
        t.on_line(&update(json!({
            "sessionUpdate": "tool_call", "toolCallId": "t1", "title": "sleep 5",
            "kind": "execute", "status": "in_progress", "rawInput": {"command": "sleep 5"}
        })));
        let done = t.on_line(r#"{"jsonrpc":"2.0","id":3,"result":{"stopReason":"end_turn"}}"#);
        assert!(events(&done).iter().any(|e| matches!(
            e,
            HarnessEvent::ItemCompleted { native_id, .. } if native_id == "t1"
        )));
        assert!(
            !events(&done)
                .iter()
                .any(|e| matches!(e, HarnessEvent::BackgroundTasks(_)))
        );
        let stray = t.on_line(&update(json!({"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "later"}})));
        assert!(
            !events(&stray)
                .iter()
                .any(|e| matches!(e, HarnessEvent::TurnStarted))
        );
    }

    #[test]
    fn initialize_advertises_form_elicitation_only() {
        let params = initialize_params();
        assert_eq!(
            params["clientCapabilities"]["elicitation"]["form"],
            json!({})
        );
        assert!(
            params["clientCapabilities"]["elicitation"]
                .get("url")
                .is_none()
        );
    }

    #[test]
    fn antigravity_elicitation_fixture_opens_question_widget_and_encodes_reply() {
        use loft_protocol::QuestionAnswer;

        let fixture = include_str!("../fixtures/antigravity-1.5.22-elicitation.jsonl");
        let mut lines = fixture.lines();
        let mut t = antigravity_translator();
        t.initialize();
        t.start_turn("ask me two questions");
        t.on_line(lines.next().unwrap()); // initialize
        t.on_line(lines.next().unwrap()); // session/new

        // `ask_question` tool_call normalizes to `AskUserQuestion` so the UI
        // renders it as a question record rather than a raw tool line.
        let started = t.on_line(lines.next().unwrap());
        assert!(events(&started).iter().any(|e| matches!(
            e,
            HarnessEvent::ItemStarted {
                native_id,
                body: ItemBody::ToolCall { tool, .. },
                ..
            } if native_id == "call_q1" && tool == "AskUserQuestion"
        )));

        // Pending update while waiting for elicitation.
        t.on_line(lines.next().unwrap());

        // `elicitation/create` pairs `q1`+`q1_other` and `q2`+`q2_other` into 2 Questions.
        let elicited = t.on_line(lines.next().unwrap());
        let (req_id, questions, related) = events(&elicited)
            .into_iter()
            .find_map(|e| match e {
                HarnessEvent::RequestOpened {
                    native_id,
                    kind: RequestKind::Question,
                    detail,
                    options,
                    related_item,
                    ..
                } => {
                    assert_eq!(
                        options,
                        &vec![
                            DecisionKind::AllowOnce,
                            DecisionKind::Deny,
                            DecisionKind::DenyAndStop
                        ]
                    );
                    let qs: Vec<Question> =
                        serde_json::from_value(detail["questions"].clone()).unwrap();
                    Some((native_id.clone(), qs, related_item.clone()))
                }
                _ => None,
            })
            .expect("RequestKind::Question opened");
        assert_eq!(req_id, "1#1");
        assert_eq!(related.as_deref(), Some("call_q1"));
        assert_eq!(questions.len(), 2);
        assert_eq!(questions[0].id, "q1");
        assert_eq!(questions[0].question, "Which color?");
        assert!(!questions[0].multi_select);
        assert!(questions[0].allow_other);
        assert_eq!(
            questions[0]
                .options
                .iter()
                .map(|o| o.label.as_str())
                .collect::<Vec<_>>(),
            vec!["Red", "Blue"]
        );
        assert_eq!(questions[1].id, "q2");
        assert_eq!(questions[1].question, "Which extras?");
        assert!(questions[1].multi_select);
        assert!(questions[1].allow_other);
        assert_eq!(
            questions[1]
                .options
                .iter()
                .map(|o| o.label.as_str())
                .collect::<Vec<_>>(),
            vec!["Tests", "Docs"]
        );

        // Answering maps labels back to `const` values and custom text to `*_other`.
        let reply = RequestReply {
            answers: vec![
                QuestionAnswer {
                    id: "q1".into(),
                    answers: vec!["Red".into()],
                },
                QuestionAnswer {
                    id: "q2".into(),
                    answers: vec!["Tests".into(), "Docs".into(), "custom".into()],
                },
            ],
            message: None,
        };
        let responded = t.respond_with("1#1", DecisionKind::AllowOnce, Some(&reply));
        assert_eq!(
            sends(&responded),
            vec![&json!({
                "jsonrpc": "2.0",
                "id": "1",
                "result": {
                    "action": "accept",
                    "content": {
                        "q1": "1",
                        "q2": ["1", "2"],
                        "q2_other": "custom"
                    }
                }
            })]
        );
        assert!(events(&responded).iter().any(|e| matches!(
            e,
            HarnessEvent::RequestResolved { native_id } if native_id == "1#1"
        )));

        // Remaining updates finish the tool call and turn cleanly.
        let mut rest = Vec::new();
        for line in lines {
            rest.extend(t.on_line(line));
        }
        assert!(events(&rest).iter().any(|e| matches!(
            e,
            HarnessEvent::ItemCompleted { native_id, status: ItemStatus::Completed, .. }
                if native_id == "call_q1"
        )));
        assert!(events(&rest).iter().any(|e| matches!(
            e,
            HarnessEvent::TurnCompleted {
                status: TurnStatus::Completed,
                ..
            }
        )));
    }

    #[test]
    fn elicitation_other_only_decline_cancel_and_interrupt() {
        use loft_protocol::QuestionAnswer;

        let req = |id: &str| {
            json!({
                "jsonrpc": "2.0",
                "id": id,
                "method": "elicitation/create",
                "params": {
                    "sessionId": "S",
                    "mode": "form",
                    "message": "The agent has a question.",
                    "requestedSchema": {
                        "type": "object",
                        "properties": {
                            "q1": {
                                "type": "string",
                                "title": "Which DB?",
                                "oneOf": [
                                    {"const": "1", "title": "(Recommended) SQLite"},
                                    {"const": "2", "title": "Postgres"}
                                ]
                            },
                            "q1_other": {
                                "type": "string",
                                "title": "Other"
                            }
                        }
                    }
                }
            })
            .to_string()
        };

        // Custom-only answer omits `q1` and populates `q1_other`.
        let mut t = ready();
        t.start_turn("go");
        t.on_line(&req("e1"));
        let reply = RequestReply {
            answers: vec![QuestionAnswer {
                id: "q1".into(),
                answers: vec!["DuckDB".into()],
            }],
            message: None,
        };
        let out = t.respond_with("e1#1", DecisionKind::AllowOnce, Some(&reply));
        assert_eq!(
            sends(&out)[0]["result"],
            json!({ "action": "accept", "content": { "q1_other": "DuckDB" } })
        );

        // Skip (Deny) sends `decline`.
        t.on_line(&req("e2"));
        let out = t.respond_with("e2#2", DecisionKind::Deny, None);
        assert_eq!(sends(&out)[0]["result"], json!({ "action": "decline" }));

        // Stop (DenyAndStop) sends `cancel` and `session/cancel`.
        t.on_line(&req("e3"));
        let out = t.respond_with("e3#3", DecisionKind::DenyAndStop, None);
        assert_eq!(sends(&out)[0]["result"], json!({ "action": "cancel" }));
        assert_eq!(sends(&out)[1]["method"], "session/cancel");

        // Interrupting while an elicitation is open replies `cancel`.
        let mut t2 = ready();
        t2.start_turn("go");
        t2.on_line(&req("e4"));
        let out = t2.interrupt();
        assert_eq!(sends(&out)[0]["method"], "session/cancel");
        assert_eq!(sends(&out)[1]["id"], "e4");
        assert_eq!(sends(&out)[1]["result"], json!({ "action": "cancel" }));
        assert!(events(&out).iter().any(|e| matches!(
            e,
            HarnessEvent::RequestResolved { native_id } if native_id == "e4#1"
        )));
    }

    #[test]
    fn elicitation_handles_all_form_schema_types_and_rejects_unsupported() {
        use loft_protocol::QuestionAnswer;

        let mut t = ready();
        t.start_turn("configure");

        // Unsupported URL mode returns -32602.
        let url_out = t.on_line(
            &json!({
                "jsonrpc": "2.0",
                "id": 44,
                "method": "elicitation/create",
                "params": {
                    "sessionId": "S",
                    "mode": "url",
                    "elicitationId": "oauth-1",
                    "url": "https://example.com/auth",
                    "message": "Sign in"
                }
            })
            .to_string(),
        );
        assert_eq!(sends(&url_out)[0]["error"]["code"], -32602);
        assert!(events(&url_out).is_empty());

        // Unsupported property type returns -32602.
        let bad_prop = t.on_line(
            &json!({
                "jsonrpc": "2.0",
                "id": 45,
                "method": "elicitation/create",
                "params": {
                    "sessionId": "S",
                    "mode": "form",
                    "message": "Bad",
                    "requestedSchema": {
                        "type": "object",
                        "properties": {
                            "nested": { "type": "object" }
                        }
                    }
                }
            })
            .to_string(),
        );
        assert_eq!(sends(&bad_prop)[0]["error"]["code"], -32602);

        // Full restricted JSON Schema: string, integer, number, boolean, plain enum,
        // items.enum, plus numeric key ordering (q2 before q10).
        let form = t.on_line(
            &json!({
                "jsonrpc": "2.0",
                "id": 46,
                "method": "elicitation/create",
                "params": {
                    "sessionId": "S",
                    "mode": "form",
                    "message": "Project settings",
                    "requestedSchema": {
                        "type": "object",
                        "properties": {
                            "q10": { "type": "boolean", "title": "Enable Logging" },
                            "q2": { "type": "integer", "title": "Port" },
                            "q3": { "type": "number", "title": "Timeout" },
                            "q1": { "type": "string", "title": "Name" },
                            "q4": { "type": "string", "title": "Color", "enum": ["Red", "Blue"] },
                            "q5": { "type": "array", "title": "Tags", "items": { "type": "string", "enum": ["cli", "web"] } }
                        }
                    }
                }
            })
            .to_string(),
        );
        let qs: Vec<Question> = match events(&form)[0] {
            HarnessEvent::RequestOpened { detail, .. } => {
                serde_json::from_value(detail["questions"].clone()).unwrap()
            }
            other => panic!("{other:?}"),
        };
        assert_eq!(
            qs.iter().map(|q| q.id.as_str()).collect::<Vec<_>>(),
            vec!["q1", "q2", "q3", "q4", "q5", "q10"]
        );
        let reply = RequestReply {
            answers: vec![
                QuestionAnswer {
                    id: "q1".into(),
                    answers: vec!["demo".into()],
                },
                QuestionAnswer {
                    id: "q2".into(),
                    answers: vec!["8080".into()],
                },
                QuestionAnswer {
                    id: "q3".into(),
                    answers: vec!["1.5".into()],
                },
                QuestionAnswer {
                    id: "q4".into(),
                    answers: vec!["Blue".into()],
                },
                QuestionAnswer {
                    id: "q5".into(),
                    answers: vec!["cli".into(), "web".into()],
                },
                QuestionAnswer {
                    id: "q10".into(),
                    answers: vec!["Yes".into()],
                },
            ],
            message: None,
        };
        let out = t.respond_with("46#1", DecisionKind::AllowOnce, Some(&reply));
        assert_eq!(
            sends(&out)[0]["result"],
            json!({
                "action": "accept",
                "content": {
                    "q1": "demo",
                    "q2": 8080,
                    "q3": 1.5,
                    "q4": "Blue",
                    "q5": ["cli", "web"],
                    "q10": true
                }
            })
        );
    }

    #[test]
    fn opencode_fixture_emits_available_commands() {
        let mut t = translator(None);
        t.initialize();
        let all: Vec<_> = FIXTURE.lines().flat_map(|l| t.on_line(l)).collect();
        let cmds = events(&all)
            .into_iter()
            .find_map(|e| match e {
                HarnessEvent::CommandsAvailable(cmds) => Some(cmds),
                _ => None,
            })
            .expect("CommandsAvailable from opencode fixture");
        let names: Vec<&str> = cmds.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(names, vec!["init", "review", "goal", "compact"]);
        assert!(cmds.iter().all(|c| c.builtin));
        assert_eq!(cmds[0].description, "guided AGENTS.md setup");
    }

    #[test]
    fn a_skill_the_chat_goes_without_is_no_command_of_it() {
        let update = update(json!({
            "sessionUpdate": "available_commands_update",
            "availableCommands": [{ "name": "init" }, { "name": "letters" }]
        }));
        for (is_in_its_settings, names) in [(true, vec!["init"]), (false, vec!["init", "letters"])]
        {
            let mut t = ready();
            t.given.without = loft_protocol::LeftOut::of_skills(["letters"]);
            t.is_given_in_its_settings = is_in_its_settings;
            let out = t.on_line(&update);
            let [HarnessEvent::CommandsAvailable(all)] = &events(&out)[..] else {
                panic!("{out:?}");
            };
            let all: Vec<&str> = all.iter().map(|command| &*command.name).collect();
            assert_eq!(all, names);
        }
    }

    #[test]
    fn antigravity_available_commands_includes_usage_once() {
        let mut t = ready();
        t.is_antigravity = true;
        let out = t.on_line(&update(json!({
            "sessionUpdate": "available_commands_update",
            "availableCommands": [
                { "name": "goal", "description": "Run until done." },
                { "name": "/compact", "description": "Compact history." }
            ]
        })));
        let cmds = match events(&out)[..] {
            [HarnessEvent::CommandsAvailable(cmds)] => cmds,
            ref other => panic!("expected CommandsAvailable, got {other:?}"),
        };
        let names: Vec<&str> = cmds.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(names, vec!["goal", "compact", "usage"]);
        assert!(cmds[2].builtin);

        // If the agent already lists `usage`, don't duplicate it.
        let out = t.on_line(&update(json!({
            "sessionUpdate": "available_commands_update",
            "availableCommands": [
                { "name": "usage", "description": "Custom usage" }
            ]
        })));
        let cmds = match events(&out)[..] {
            [HarnessEvent::CommandsAvailable(cmds)] => cmds,
            ref other => panic!("expected CommandsAvailable, got {other:?}"),
        };
        assert_eq!(cmds.len(), 1);
        assert_eq!(cmds[0].description, "Custom usage");
    }

    #[test]
    fn kiro_available_commands_keep_hints_and_distinguish_skills() {
        let mut t = ready();
        t.is_kiro = true;
        let out = t.on_line(&update(json!({
            "sessionUpdate": "available_commands_update",
            "availableCommands": [
                {
                    "name": "general-task-execution",
                    "description": "Delegate a task",
                    "input": { "hint": "task to delegate" },
                    "_meta": { "kiro": { "type": "custom-agent", "resource": { "resourceType": "agent", "source": { "origin": "bundled" } } } }
                },
                {
                    "name": "my-skill",
                    "description": "A user skill",
                    "input": { "hint": "optional context" },
                    "_meta": { "kiro": { "type": "skill", "resource": { "resourceType": "skill", "source": { "origin": "user" } } } }
                }
            ]
        })));
        let cmds = match events(&out)[..] {
            [HarnessEvent::CommandsAvailable(cmds)] => cmds,
            ref other => panic!("expected CommandsAvailable, got {other:?}"),
        };
        let names: Vec<&str> = cmds.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(
            names,
            vec!["general-task-execution", "my-skill", "compact", "context"]
        );
        assert_eq!(cmds[0].argument_hint, "task to delegate");
        assert!(cmds[0].builtin);
        assert_eq!(cmds[1].argument_hint, "optional context");
        assert!(!cmds[1].builtin);
        assert!(cmds[2].builtin && cmds[3].builtin);
    }

    #[test]
    fn kiro_compact_uses_extension_rpc_and_completes_turn() {
        let mut t = ready();
        t.is_kiro = true;
        let out = t.start_turn("/compact");
        assert!(matches!(events(&out)[..], [HarnessEvent::TurnStarted]));
        let sent = sends(&out);
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0]["method"], "_kiro/session/compact");
        assert_eq!(sent[0]["params"]["sessionId"], "S");
        let id = sent[0]["id"].as_u64().unwrap();

        let done = t.on_line(
            &json!({ "jsonrpc": "2.0", "id": id, "result": { "success": true } }).to_string(),
        );
        assert!(events(&done).iter().any(|e| matches!(
            e,
            HarnessEvent::TurnCompleted {
                status: TurnStatus::Completed,
                error: None,
                ..
            }
        )));
    }

    #[test]
    fn kiro_context_query_and_session_info_update_build_context_card() {
        let mut t = ready();
        t.is_kiro = true;
        let out = t.query_context();
        let sent = sends(&out);
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0]["method"], "_kiro/session/context");
        let id = sent[0]["id"].as_u64().unwrap();

        // Kiro answers `result: null` and pushes `session_info_update`.
        let ack = t.on_line(&json!({ "jsonrpc": "2.0", "id": id, "result": null }).to_string());
        assert!(ack.is_empty());

        let info_out = t.on_line(&update(json!({
            "sessionUpdate": "session_info_update",
            "_meta": {
                "kiro": {
                    "kind": "context_usage",
                    "usagePercentage": 2.0,
                    "summarizationThreshold": 80,
                    "breakdown": {
                        "contextFiles": {
                            "tokens": 12000,
                            "items": [{ "name": "AGENTS.md", "uri": "file:///repo/AGENTS.md", "tokens": 12000 }]
                        },
                        "tools": { "tokens": 4000, "builtin": { "tokens": 3000 }, "mcp": { "tokens": 1000 } },
                        "memory": { "tokens": 0 },
                        "yourPrompts": { "tokens": 2500 },
                        "kiroResponses": { "tokens": 1500 },
                        "sessionFiles": { "tokens": 0, "items": [] }
                    }
                }
            }
        })));
        assert!(events(&info_out).iter().any(|e| matches!(
            e,
            HarnessEvent::ContextUsed(ContextUse {
                tokens: 20_000,
                window: Some(1_000_000)
            })
        )));
        let card = info_out
            .iter()
            .find_map(|o| match o {
                Out::QueryReply(Ok(v)) => Some(v),
                _ => None,
            })
            .expect("QueryReply for Kiro /context");
        assert_eq!(card["totalTokens"], 20_000);
        assert_eq!(card["maxTokens"], 1_000_000);
        assert_eq!(card["isAutoCompactEnabled"], true);
        assert_eq!(card["autoCompactThreshold"], 800_000);
        assert_eq!(card["memoryFiles"][0]["path"], "/repo/AGENTS.md");
        assert_eq!(card["messageBreakdown"]["userMessageTokens"], 2500);
    }

    #[test]
    fn available_commands_kept_during_session_load_replay_and_filtered_by_session() {
        let mut t = translator(Some("S"));
        t.initialize();
        t.on_line(
            r#"{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":1,"agentCapabilities":{"loadSession":true}}}"#,
        );
        // `replaying` is now true until `session/load` completes.
        assert!(t.replaying);
        let out = t.on_line(&update(json!({
            "sessionUpdate": "available_commands_update",
            "availableCommands": [{ "name": "compact", "description": "Compact" }]
        })));
        assert!(matches!(
            events(&out)[..],
            [HarnessEvent::CommandsAvailable(_)]
        ));

        // Once session `S` is active, a child session's update is ignored.
        t.on_line(r#"{"jsonrpc":"2.0","id":2,"result":{"sessionId":"S"}}"#);
        let child = json!({
            "jsonrpc": "2.0",
            "method": "session/update",
            "params": {
                "sessionId": "child-session",
                "update": {
                    "sessionUpdate": "available_commands_update",
                    "availableCommands": [{ "name": "other", "description": "Ignored" }]
                }
            }
        })
        .to_string();
        assert!(events(&t.on_line(&child)).is_empty());
    }

    #[test]
    fn kiro_steering_uses_extension_rpc_and_replays_fixture() {
        let mut t = Translator::new("Kiro", "/tmp/probe".into(), None, None, None, vec![]);
        t.is_kiro = true;
        t.initialize();
        let turn_fixture = include_str!("../fixtures/kiro-3.6.0-turn.jsonl");
        let mut setup = turn_fixture.lines();
        t.on_line(setup.next().unwrap());
        t.on_line(setup.next().unwrap());

        let start = t.start_turn("Run `sleep 3 && echo done`");
        assert_eq!(sends(&start)[0]["method"], "session/prompt");
        assert_eq!(sends(&start)[0]["id"], 3);

        let fixture = include_str!("../fixtures/kiro-3.8.1-steering.jsonl");
        let lines: Vec<&str> = fixture.lines().collect();
        // Pre-steer text and tool call arrive while prompt 3 is active.
        t.on_line(lines[0]);
        t.on_line(lines[1]);

        let steered = t.steer_with("Reply with the exact word PINEAPPLE.", Vec::new());
        let sent = sends(&steered);
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0]["method"], "_session/steer");
        assert_eq!(sent[0]["id"], 4);
        assert_eq!(sent[0]["params"]["sessionId"], "S");
        assert_eq!(
            sent[0]["params"]["message"],
            "Reply with the exact word PINEAPPLE."
        );
        // Original `session/prompt` stays active; `_session/steer` does not replace it.
        assert_eq!(t.active_prompt, Some(3));

        // Replay `steering_queued`, the `_session/steer` ack, tool completion,
        // `steering_injected`, the steered reply, `steering_cleared`, and the
        // original prompt completion.
        let mut all_out = Vec::new();
        for line in &lines[2..] {
            all_out.extend(t.on_line(line));
        }
        let all_events = events(&all_out);
        assert!(all_events.iter().any(|e| matches!(
            e,
            HarnessEvent::ItemDelta {
                channel: DeltaChannel::Text,
                text,
                ..
            } if text == "PINEAPPLE"
        )));
        let completed: Vec<_> = all_events
            .iter()
            .filter(|e| matches!(e, HarnessEvent::TurnCompleted { .. }))
            .collect();
        assert_eq!(completed.len(), 1);
        assert!(matches!(
            completed[0],
            HarnessEvent::TurnCompleted {
                status: TurnStatus::Completed,
                ..
            }
        ));
    }

    #[test]
    fn kiro_steering_splits_open_text_stream_on_injection() {
        let mut t = Translator::new("Kiro", "/tmp/probe".into(), None, None, None, vec![]);
        t.is_kiro = true;
        t.initialize();
        let turn_fixture = include_str!("../fixtures/kiro-3.6.0-turn.jsonl");
        let mut setup = turn_fixture.lines();
        t.on_line(setup.next().unwrap());
        t.on_line(setup.next().unwrap());
        t.start_turn("explain something");

        let pre = t.on_line(&update(json!({
            "sessionUpdate": "agent_message_chunk",
            "content": { "type": "text", "text": "Before steer." }
        })));
        let pre_id = events(&pre)
            .into_iter()
            .find_map(|e| match e {
                HarnessEvent::ItemStarted { native_id, .. } => Some(native_id),
                _ => None,
            })
            .expect("initial message item");

        t.steer_with("Change direction.", Vec::new());
        t.on_line(r#"{"jsonrpc":"2.0","id":4,"result":{"queued":true,"messageId":"steer-1"}}"#);

        let injected = t.on_line(&update(json!({
            "sessionUpdate": "session_info_update",
            "_meta": { "kiro": { "kind": "steering_injected", "messageId": "steer-1" } }
        })));
        assert!(events(&injected).iter().any(|e| matches!(
            e,
            HarnessEvent::ItemCompleted { native_id, .. } if native_id == pre_id
        )));

        let post = t.on_line(&update(json!({
            "sessionUpdate": "agent_message_chunk",
            "content": { "type": "text", "text": "After steer." }
        })));
        let post_id = events(&post)
            .into_iter()
            .find_map(|e| match e {
                HarnessEvent::ItemStarted { native_id, .. } => Some(native_id),
                _ => None,
            })
            .expect("new message item after steer injection");
        assert_ne!(pre_id, post_id);
    }

    #[test]
    fn kiro_steering_error_and_images_leave_turn_running() {
        let mut t = Translator::new("Kiro", "/tmp/probe".into(), None, None, None, vec![]);
        t.is_kiro = true;
        t.initialize();
        let turn_fixture = include_str!("../fixtures/kiro-3.6.0-turn.jsonl");
        let mut setup = turn_fixture.lines();
        t.on_line(setup.next().unwrap());
        t.on_line(setup.next().unwrap());
        t.start_turn("work");

        // Image-only steer warns and does not send an empty `_session/steer`.
        let img_only = t.steer_with("  ", vec![("image/png".into(), "AA==".into())]);
        assert!(sends(&img_only).is_empty());
        assert!(matches!(
            events(&img_only)[..],
            [HarnessEvent::Notice {
                level: NoticeLevel::Warning,
                ..
            }]
        ));

        // Text + image warns about the image and still sends the text.
        let both = t.steer_with("focus on tests", vec![("image/png".into(), "AA==".into())]);
        assert_eq!(sends(&both).len(), 1);
        assert_eq!(sends(&both)[0]["method"], "_session/steer");
        assert_eq!(sends(&both)[0]["params"]["message"], "focus on tests");
        assert!(events(&both).iter().any(|e| matches!(
            e,
            HarnessEvent::Notice {
                level: NoticeLevel::Warning,
                ..
            }
        )));

        // An error reply to `_session/steer` emits a warning without ending the turn.
        let err = t.on_line(
            r#"{"jsonrpc":"2.0","id":4,"error":{"code":-32603,"message":"steer rejected"}}"#,
        );
        assert!(events(&err).iter().any(|e| matches!(
            e,
            HarnessEvent::Notice {
                level: NoticeLevel::Warning,
                text,
            } if text.contains("couldn't steer")
        )));
        assert!(
            !events(&err)
                .iter()
                .any(|e| matches!(e, HarnessEvent::TurnCompleted { .. }))
        );
        assert_eq!(t.active_prompt, Some(3));
    }

    #[test]
    fn antigravity_invoke_subagent_is_subagent_kind_and_stays_open_with_receipt() {
        let mut t = antigravity_translator();
        t.initialize();
        t.start_turn("spawn helpers");
        t.on_line(r#"{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":1,"agentCapabilities":{},"agentInfo":{"name":"Antigravity ACP Server","version":"1.5.25"}}}"#);
        t.on_line(r#"{"jsonrpc":"2.0","id":2,"result":{"sessionId":"S"}}"#);
        let notices = t.take_subagent_notices();
        assert!(notices.iter().any(|n| matches!(
            n,
            SubagentNotice::SessionReady { session_id, resumed: false } if session_id == "S"
        )));

        let start = t.on_line(&update(json!({
            "sessionUpdate": "tool_call",
            "toolCallId": "call_sub1",
            "name": "invoke_subagent",
            "status": "in_progress",
            "kind": "other",
            "title": "Run invoke_subagent",
            "rawInput": {
                "Role": "Obsidian Dragon Artist",
                "Prompt": "Render the icon",
                "TypeName": "image-generator"
            }
        })));
        assert!(events(&start).iter().any(|e| matches!(
            e,
            HarnessEvent::ItemStarted {
                native_id,
                body: ItemBody::ToolCall {
                    tool,
                    tool_kind: ToolKind::Subagent,
                    title,
                    ..
                },
                parent: None,
            } if native_id == "call_sub1" && tool == "Agent" && title == "Obsidian Dragon Artist"
        )));
        assert_eq!(
            t.take_subagent_notices(),
            vec![SubagentNotice::Launched {
                tool_call_id: "call_sub1".into(),
                role: "Obsidian Dragon Artist".into(),
                prompt: "Render the icon".into(),
            }]
        );

        // Immediate ACP completion becomes a launch receipt (`ToolOutput`),
        // keeping the subagent item open until its transcript finishes.
        let launch_done = t.on_line(&update(json!({
            "sessionUpdate": "tool_call_update",
            "toolCallId": "call_sub1",
            "name": "invoke_subagent",
            "status": "completed",
            "kind": "other",
            "title": "Run invoke_subagent",
            "rawInput": {
                "Role": "Obsidian Dragon Artist",
                "Prompt": "Render the icon",
                "TypeName": "image-generator"
            }
        })));
        assert!(events(&launch_done).iter().any(|e| matches!(
            e,
            HarnessEvent::ToolOutput {
                native_id,
                result: ToolResult { output, is_error: false, .. },
            } if native_id == "call_sub1" && output == "Async agent launched"
        )));
        assert!(
            !events(&launch_done)
                .iter()
                .any(|e| matches!(e, HarnessEvent::ItemCompleted { .. })),
            "launch completion must not close the subagent card early"
        );

        // `send_message` and `manage_subagents` emit watcher notices.
        t.on_line(&update(json!({
            "sessionUpdate": "tool_call",
            "toolCallId": "call_msg",
            "name": "send_message",
            "status": "completed",
            "kind": "other",
            "rawInput": {"Recipient": "conv-1", "Message": "retry"}
        })));
        t.on_line(&update(json!({
            "sessionUpdate": "tool_call",
            "toolCallId": "call_kill",
            "name": "manage_subagents",
            "status": "completed",
            "kind": "other",
            "rawInput": {"Action": "kill", "ConversationIds": ["conv-1"]}
        })));
        assert_eq!(
            t.take_subagent_notices(),
            vec![
                SubagentNotice::SentMessage {
                    recipient: "conv-1".into(),
                },
                SubagentNotice::Killed {
                    conversation_ids: Some(vec!["conv-1".into()]),
                },
            ]
        );
    }
}
