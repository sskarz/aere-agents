// Changed for Aere Agents.
//! The harness abstraction (PLAN §2.1–2.3).
//!
//! A [`Harness`] opens [`SessionHandle`]s. A session is an actor: the core sends
//! [`SessionCommand`]s and receives canonical [`HarnessEvent`]s. Adapters
//! (Claude, Codex, ACP, fake) translate their native protocol into these.

mod asked;
pub mod brought;
pub mod counts;
pub mod earlier;
pub mod events;
pub mod fake;
pub mod given;
pub mod hidden;
pub mod jsonc;
pub mod modes;
pub mod own;
pub mod plugins;
pub mod process;
pub mod session;
pub mod wire;

pub use asked::{Asked, Refused, says_nothing};
pub use brought::{Brought, ProjectFiles};
pub use given::{Given, Takes};

use loft_protocol::{
    DecisionKind, DeltaChannel, HarnessId, ItemBody, ItemStatus, LeftOut, NoticeLevel,
    PermissionMode, RequestKind, TurnStatus, Usage,
};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tokio::sync::mpsc;

/// Under this name an agent's environment holds a key of the person's own that
/// the agent takes once it runs. Its harness takes it out first: the agent is
/// never started with it.
pub const SIGN_IN_KEY: &str = "AERE_SIGN_IN_KEY";

/// Why a turn ended that ran into its agent's own limit for one: of words, or of steps.
pub const TURN_LIMIT: &str = "The agent hit its limit for one turn.";

/// Everything needed to start (or resume) one provider session.
#[derive(Debug, Clone)]
pub struct SessionConfig {
    /// For logging only.
    pub thread_label: String,
    pub cwd: PathBuf,
    pub model: Option<String>,
    /// Reasoning effort; `None` = the model's default.
    pub effort: Option<String>,
    /// `None` = don't pass any mode; the harness's own default applies.
    pub permission_mode: Option<PermissionMode>,
    /// The agent's own mode to use, when one of those was picked;
    /// `permission_mode` is then only how much it lets the agent do.
    pub mode_id: Option<String>,
    /// Nobody picked the mode (`modes::Picked::open`).
    pub mode_open: bool,
    /// The modes the agent was last heard to offer; empty if it wasn't asked.
    pub modes: Vec<loft_protocol::ModeInfo>,
    /// The mode the conversation to resume began in by itself, if known.
    pub own_mode: Option<String>,
    /// No mode is picked (or `mode_open`), but the conversation to resume or fork ran in one:
    /// an agent that keeps the last mode is to go back to its own.
    pub left_mode: bool,
    /// Resume this native session.
    pub resume: Option<String>,
    /// Pre-assigned native session id for a brand-new session (Claude).
    pub new_session_id: Option<String>,
    /// Start as a native fork of this session (ADR-0011); ignored when
    /// `resume` is set.
    pub fork_from: Option<String>,
    /// With `fork_from`: fork through this turn marker only.
    pub fork_at: Option<String>,
    /// Environment for the child (login-shell capture).
    pub env: Arc<HashMap<String, String>>,
    /// Resolved binary path, or `None` to resolve via `env["PATH"]`.
    pub binary: Option<PathBuf>,
    pub extra_args: Vec<String>,
    /// MCP servers to attach to the session (e.g. the Aere Agents server).
    pub mcp_servers: Vec<McpServer>,
    /// Tools the harness may use without asking (e.g. `mcp__agentloft`).
    pub allowed_tools: Vec<String>,
    /// What to do with what the project's own files bring
    /// ([`Harness::project_files`]).
    pub project_files: ProjectFiles,
    /// Said to the agent next to its own instructions for the whole
    /// session. `None` unless the user asked for it, or lets agents work on
    /// another machine (Codex): an agent works as it does on its own.
    pub standing_note: Option<String>,
    /// Aere's own private folder (`loft_config::Paths::private_dir`), which
    /// the agent has to keep out of: the one thing it is told that the person
    /// didn't pick, in the agent's own way (`docs/who-may.md`). Nothing else
    /// it may read or do changes with it.
    pub private_dir: Option<PathBuf>,
    /// What the person gave the project for its agents, as far as this one
    /// takes it ([`Harness::takes`]).
    pub given: Given,
}

impl SessionConfig {
    /// Which mode the session is to be in.
    pub fn picked(&self) -> modes::Picked {
        modes::Picked {
            level: self.permission_mode,
            id: self.mode_id.clone(),
            open: self.mode_open,
            unsure: false,
        }
    }
}

/// A stdio MCP server to attach to an agent session.
#[derive(Debug, Clone, PartialEq)]
pub struct McpServer {
    pub name: String,
    pub command: String,
    pub args: Vec<String>,
    /// Variables of [`SessionConfig::env`] this server needs. Handed on by
    /// name, or on the agent's stdin: never a value in its arguments, which
    /// every program on the computer can read.
    pub env: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HandoffRole {
    User,
    Assistant,
}

/// One historical message in a cross-harness context handoff.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HandoffMessage {
    pub role: HandoffRole,
    pub text: String,
}

/// Budgeted historical context handed to a harness on the first turn after
/// switching harnesses. Harnesses supporting native history injection (Codex
/// `thread/inject_items`) inject `header` + `messages` directly; others
/// prepend `inline` to the user's message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HandoffContext {
    pub header: String,
    pub messages: Vec<HandoffMessage>,
    /// Pre-rendered inline context for harnesses without native injection
    /// (or if native injection is unsupported by the CLI).
    pub inline: String,
}

#[derive(Debug, Clone)]
pub struct TurnInput {
    pub text: String,
    pub images: Vec<ImageInput>,
    /// What the person allowed of what the agent's reviewer had refused
    /// ([`HarnessEvent::HeldBack`]'s `approval`). It is said with this
    /// message or, when that never goes out, not at all.
    pub allowed: Vec<serde_json::Value>,
    /// Aere's own words, told the agent beside this message and not in it. For Codex alone, which says when it has them
    /// ([`HarnessEvent::Told`]).
    pub beside: Option<String>,
    pub handoff: Option<HandoffContext>,
    /// The conversation has no name yet, and this is what the person wrote:
    /// an agent that names one only when its app asks (Claude Code) is
    /// asked to.
    pub name_for: Option<String>,
}

impl TurnInput {
    /// Text to send to a harness that does not support native history
    /// injection: prepends the inline handoff context when present.
    pub fn prompt_text(&self) -> std::borrow::Cow<'_, str> {
        match &self.handoff {
            Some(h) if !h.inline.is_empty() => {
                std::borrow::Cow::Owned(format!("{}\n\nUser message:\n{}", h.inline, self.text))
            }
            _ => std::borrow::Cow::Borrowed(&self.text),
        }
    }
}

/// An image attached to a prompt: a file the daemon stored.
#[derive(Debug, Clone, PartialEq)]
pub struct ImageInput {
    pub path: std::path::PathBuf,
    pub mime: String,
}

#[derive(Debug)]
pub enum SessionCommand {
    StartTurn(TurnInput),
    /// Add to the running turn without stopping it (agents with
    /// `Capabilities::steer`).
    Steer(TurnInput),
    Interrupt,
    /// Stop the subagent started by the tool call `native_id` (agents that
    /// can't stop one subagent ignore it).
    StopSubagent(String),
    /// Ask the agent for a report; agents that can't answer drop `reply`.
    Query {
        kind: loft_protocol::AgentInfoKind,
        reply: tokio::sync::oneshot::Sender<Result<serde_json::Value, String>>,
    },
    /// Ask how much of its plan is used, in the form `Harness::plan_limits`
    /// answers in and as cheaply: no tokens, nothing else worked out. Agents
    /// that don't say drop `reply`.
    Limits {
        reply: tokio::sync::oneshot::Sender<Result<serde_json::Value, String>>,
    },
    Respond {
        native_request_id: String,
        decision: DecisionKind,
        /// Answers to a question, or feedback on a plan.
        reply: Option<loft_protocol::RequestReply>,
    },
    SetModel(Option<String>),
    SetEffort(Option<String>),
    SetPermissionMode(modes::Picked),
    Shutdown,
}

#[derive(Debug, Clone, Default)]
pub struct ToolResult {
    pub output: String,
    pub is_error: bool,
    /// Pictures the tool answered with (an image file it read, a
    /// screenshot): the daemon stores them and shows them under the call.
    pub images: Vec<ToolImage>,
}

/// A picture in a tool's answer, as the agent got it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolImage {
    pub mime: String,
    /// Base64, as agents send it.
    pub data: String,
}

impl ToolImage {
    /// A picture block from any agent's protocol: MCP and ACP
    /// (`{"type":"image","data","mimeType"}`) or Anthropic's
    /// (`{"type":"image","source":{"type":"base64","data","media_type"}}`).
    /// Only the types agents take as pictures (`IMAGE_MIMES`).
    pub fn from_block(block: &serde_json::Value) -> Option<Self> {
        if block.get("type").and_then(|t| t.as_str()) != Some("image") {
            return None;
        }
        let source = block.get("source").unwrap_or(block);
        let s = |k: &str| source.get(k).and_then(|v| v.as_str());
        let mime = s("mimeType").or_else(|| s("media_type"))?;
        let data = s("data")?;
        (loft_protocol::IMAGE_MIMES.contains(&mime) && !data.is_empty()).then(|| ToolImage {
            mime: mime.to_owned(),
            data: data.to_owned(),
        })
    }
}

/// [`HarnessEvent::LostChat`], for what the agent answered when it was asked
/// for the conversation.
pub fn lost_chat(said: &str) -> HarnessEvent {
    const GONE: [&str; 2] = ["no conversation found", "no rollout found"];
    const CHATS: [&str; 5] = ["session", "thread", "conversation", "chat", "resource"];
    let lower = said.to_lowercase();
    let has = |words: &[&str]| words.iter().any(|word| lower.contains(word));
    let is_gone = has(&GONE) || has(&["not found"]) && has(&CHATS);
    let why = if is_gone {
        "doesn't have this chat any more".to_owned()
    } else {
        let said: Vec<&str> = said.split_whitespace().collect();
        let said: String = said.join(" ").chars().take(300).collect();
        format!("couldn't pick this chat up where it left off ({said})")
    };
    HarnessEvent::LostChat { why, is_gone }
}

/// A turn stopped by a usage limit, and when that limit resets if the
/// agent said (`HarnessEvent::LimitReached`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct LimitHit {
    pub resets_at_ms: Option<i64>,
}

/// Canonical events every adapter emits (PLAN §2.2).
#[derive(Debug, Clone)]
pub enum HarnessEvent {
    SessionReady {
        native_session_id: String,
        model: Option<String>,
        slash_commands: Vec<String>,
        /// Models the agent offers, when it says so at session start (ACP
        /// `configOptions`); feeds the model picker.
        models: Vec<loft_protocol::ModelInfo>,
    },
    /// The turn ends without its message having reached the agent.
    Unsent,
    /// What pays for this session, whichever of its models it uses: `None`
    /// where the agent can tell but doesn't know. Agents that say it of each
    /// model instead do so in `Harness::say_who_pays`.
    Pays(Option<loft_protocol::Pay>),
    /// The modes the agent offers in this session.
    ModesAvailable(Vec<loft_protocol::ModeInfo>),
    /// The agent works in the mode `now`, and not in the one it was `asked`
    /// to: it has none such, or none was picked.
    InMode {
        asked: modes::Picked,
        now: modes::Picked,
    },
    /// The agent refused the model it was `asked` to use, or has none such: it
    /// stays on the one it is on `now`. (Not said of a session that starts and
    /// doesn't list the model: another start may.)
    StaysOnModel {
        asked: Option<String>,
        now: String,
    },
    /// The mode a new conversation has by itself, before anything was asked
    /// of it.
    OwnMode(String),
    /// The agent's slash commands with what they do (Claude's initialize
    /// response).
    CommandsAvailable(Vec<loft_protocol::SlashCommandInfo>),
    /// Work the agent started that is still going (background shells,
    /// subagents): what each is. Empty once all have finished.
    BackgroundTasks(Vec<String>),
    /// Whether the agent's process holds something, though no turn runs,
    /// that ending it would lose (a job it scheduled, a goal it works
    /// toward, a command it left running): it isn't ended for having
    /// nothing to do.
    Holds(bool),
    /// The agent can't pick a conversation up again in a new process: this
    /// one isn't ended for having nothing to do.
    CannotResume,
    /// The agent can't go on with the conversation it was to resume or fork
    /// (`why`, after its name: "doesn't have this chat any more"), and
    /// hasn't begun another: a session that has none to resume takes the
    /// message. Nothing else counts after this.
    LostChat {
        why: String,
        /// It surely has it no more. Otherwise something else may have been
        /// in the way, and it is asked for it again if no new session begins.
        is_gone: bool,
    },
    /// The agent's own name for the conversation.
    Title(String),
    TurnStarted,
    ItemStarted {
        native_id: String,
        body: ItemBody,
        /// Native id of the subagent tool call this item belongs to.
        parent: Option<String>,
    },
    ItemDelta {
        native_id: String,
        channel: DeltaChannel,
        text: String,
    },
    /// A tool call's input as it stands while the agent is still writing
    /// it (`partial`), or once it is whole. Only for calls whose item was
    /// started before their input was known (a view being written, ADR-0018).
    ToolInput {
        native_id: String,
        input: serde_json::Value,
        partial: bool,
    },
    /// What a tool call gave back while the work it started goes on: a
    /// subagent launched in the background answers at once with a receipt.
    /// The item stays in progress until its `ItemCompleted`.
    ToolOutput {
        native_id: String,
        result: ToolResult,
    },
    /// An item that had ended is in progress again: a background subagent
    /// that was stopped, or had finished, and was sent another message.
    /// It ends again with an `ItemCompleted`.
    ItemReopened {
        native_id: String,
    },
    ItemCompleted {
        native_id: String,
        /// Replace the body entirely (e.g. final full text). `None` keeps the
        /// accumulated body.
        body: Option<ItemBody>,
        tool_result: Option<ToolResult>,
        status: ItemStatus,
    },
    RequestOpened {
        native_id: String,
        kind: RequestKind,
        title: String,
        detail: serde_json::Value,
        options: Vec<DecisionKind>,
        /// Native id of the item (tool call) this request is about.
        related_item: Option<String>,
    },
    RequestResolved {
        native_id: String,
    },
    /// A step the agent's own reviewer refused, and the agent goes on
    /// without: nothing waits for an answer, but the person may allow it
    /// once. `detail` says what as a request's does; `approval` is what the
    /// agent then takes ([`TurnInput::allowed`]).
    HeldBack {
        kind: RequestKind,
        title: String,
        detail: serde_json::Value,
        approval: serde_json::Value,
    },
    /// Questions for the person in the message `native_id`, which has just come whole. The agent doesn't wait: the answer is a message
    /// of its own ([`Harness::answers`]).
    Asked {
        native_id: String,
        questions: Vec<loft_protocol::Question>,
    },
    /// These of [`TurnInput::allowed`] have gone to the agent: just before
    /// their message, or for good without it, when it can't take them. Until
    /// then they are asked for again if the session ends. After an
    /// interrupt nothing more is said of them.
    ToldAllowed(Vec<serde_json::Value>),
    /// [`TurnInput::beside`] has gone to the agent.
    Told,
    /// The agent shortened the conversation: of what it was told beside messages nothing is left. Its instructions are.
    Shortened,
    /// These never will: the turn that is about to end failed before.
    NotToldAllowed(Vec<serde_json::Value>),
    /// How full the agent's context is after its latest step.
    ContextUsed(loft_protocol::ContextUse),
    /// The agent's marker for the turn so far (see `Turn::native_turn`).
    TurnMarker {
        native_turn: String,
    },
    /// The usage limit of the user's plan is what ends this turn: sent just
    /// before the `TurnCompleted` that fails it.
    LimitReached(LimitHit),
    /// The message didn't go out because the agent isn't in the mode that was
    /// picked, or can't be, and the person has to pick another: sent just
    /// before the `TurnCompleted` that fails it.
    NeedsMode,
    /// The person has to sign it in, first or again: sent just before the
    /// `TurnCompleted` that fails for it.
    SignedOut,
    TurnCompleted {
        status: TurnStatus,
        usage: Option<Usage>,
        error: Option<String>,
    },
    Notice {
        level: NoticeLevel,
        text: String,
    },
    /// The agent's own guess at the user's next message, after a turn
    /// ended (Claude's `prompt_suggestion`, when `--prompt-suggestions` is
    /// among its extra arguments). The core asks for one anyway; the first
    /// to come is offered.
    PromptSuggestion(String),
    /// The agent has read this message, which went into its running turn
    /// (Codex says so of each).
    Read(String),
    /// A cross-harness context handoff attached to the current turn was
    /// delivered (`injected = true`: native injection; `false`: inline).
    HandoffDelivered {
        injected: bool,
    },
    /// The session's process went away. No more events follow.
    Exited {
        code: Option<i32>,
        stderr_tail: String,
    },
}

pub struct SessionHandle {
    pub commands: mpsc::UnboundedSender<SessionCommand>,
    pub events: events::Events,
    /// OS pid of the agent process (process-group leader), if any.
    pub pid: Option<u32>,
}

impl SessionHandle {
    /// A connected pair: the adapter keeps the `SessionEnds`, the core gets
    /// the handle.
    pub fn pair() -> (SessionHandle, SessionEnds) {
        let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
        let (evt_tx, evt_rx) = events::pair();
        (
            SessionHandle {
                commands: cmd_tx,
                events: evt_rx,
                pid: None,
            },
            SessionEnds {
                commands: cmd_rx,
                events: evt_tx,
            },
        )
    }
}

/// The adapter side of a session.
pub struct SessionEnds {
    pub commands: mpsc::UnboundedReceiver<SessionCommand>,
    pub events: events::EventSender,
}

impl SessionEnds {
    pub fn emit(&self, event: HarnessEvent) {
        self.events.send(event);
    }
}

#[derive(Debug, Clone, Default)]
pub struct Capabilities {
    /// The client may choose the native session id up front (Claude).
    pub client_session_id: bool,
    pub steer: bool,
    /// [`SessionCommand::Interrupt`] also ends what it left at work in the
    /// background; with another that takes the end of its process.
    pub stops_background: bool,
    pub live_model_switch: bool,
    pub live_mode_switch: bool,
    /// Effort changes reach a running session; otherwise the core restarts
    /// the session (resuming it) before the next turn.
    pub live_effort_switch: bool,
    pub native_fork: bool,
    /// A `/compact` prompt compacts the conversation (a turn of its own).
    pub compact: bool,
    /// Native historical-context injection (Codex `thread/inject_items`).
    pub inject_history: bool,
}

/// What an agent says can be picked for it.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Offered {
    pub models: Vec<loft_protocol::ModelInfo>,
    pub modes: Vec<loft_protocol::ModeInfo>,
}

/// Asks a program that still runs how much of its plan is used, in the form
/// [`Harness::plan_limits`] answers in, and ends it. So does dropping this.
/// Blocking, both.
pub type AskPlan = Box<dyn FnOnce() -> anyhow::Result<serde_json::Value> + Send>;

/// How an agent says how much of its plan is used.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SaysPlan {
    /// In the chat's session (`SessionCommand::Limits`), if it does at all.
    InSession,
    /// Its program is started for the question (`Harness::plan_limits`).
    Apart,
    /// The plan doesn't pay for this model.
    NotOf,
}

pub trait Harness: Send + Sync + 'static {
    fn id(&self) -> HarnessId;
    fn capabilities(&self) -> Capabilities;
    /// What it can be told of what the person gave a project.
    fn takes(&self) -> Takes {
        Takes::default()
    }
    /// Whether this change needs a new process for the same conversation.
    fn permission_mode_requires_restart(
        &self,
        _previous: Option<PermissionMode>,
        _next: Option<PermissionMode>,
    ) -> bool {
        false
    }
    /// The person's answers to the [`HarnessEvent::Asked`] of message `native_id`, as this agent reads them: each question's place, what
    /// it was, and the answer. `None`: it has no form of its own for that.
    fn answers(&self, _native_id: &str, _given: &[(usize, String, String)]) -> Option<String> {
        None
    }
    /// Spawn the session. Must be called within a tokio runtime.
    fn open_session(&self, cfg: SessionConfig) -> anyhow::Result<SessionHandle>;
    /// What the project's own files would have this agent start, or take as
    /// allowed, by itself when it works in `cwd`: the person is asked first.
    /// Only the project's files, not the person's own.
    fn project_files(&self, _cwd: &Path, _env: &HashMap<String, String>) -> Vec<Brought> {
        Vec::new()
    }
    /// The same of a folder the person gave the project beside its own
    /// ([`Given`]), for an agent started with the person's own `args`. As
    /// project files when it isn't known to take less from there.
    fn folder_files(
        &self,
        folder: &Path,
        env: &HashMap<String, String>,
        _args: &[String],
    ) -> Vec<Brought> {
        self.project_files(folder, env)
    }
    /// The same of the copy of its skills, whose [`given::Skills::root`] is
    /// `root`.
    fn skill_files(&self, root: &Path, env: &HashMap<String, String>) -> Vec<Brought> {
        self.project_files(root, env)
    }
    /// Whether the agent can be started without what they bring
    /// ([`ProjectFiles::LeftOut`]).
    fn leaves_out(&self, _brought: &[Brought]) -> bool {
        true
    }
    /// Models and modes to offer in the picker. Blocking (may start the CLI
    /// briefly); call off the async runtime. `env` is the login environment.
    fn list_models(
        &self,
        _env: &HashMap<String, String>,
        _binary: Option<PathBuf>,
    ) -> anyhow::Result<Offered> {
        Ok(Offered::default())
    }
    /// What the agent's program says of the plugin marketplaces the person
    /// has in it, in its own words (`aere_market::Own`). `None`: nothing, or
    /// there is no such program here. Blocking.
    fn marketplaces(
        &self,
        _env: &HashMap<String, String>,
        _binary: Option<PathBuf>,
    ) -> anyhow::Result<Option<serde_json::Value>> {
        Ok(None)
    }
    /// Whether what pays goes by the model (OpenCode's come from several),
    /// so that a session can't say it for all of them.
    fn pays_by_model(&self) -> bool {
        false
    }
    /// Put what pays on each of `models`, which a session listed, for an
    /// agent where it goes by the model. Blocking (starts the CLI briefly).
    /// The program it started can then still say how much of its plan is
    /// used, if it is one that says that so.
    fn say_who_pays(
        &self,
        _env: &HashMap<String, String>,
        _binary: Option<PathBuf>,
        _models: &mut [loft_protocol::ModelInfo],
    ) -> anyhow::Result<Option<AskPlan>> {
        Ok(None)
    }
    /// How it says what a chat on `model` has used of its plan.
    fn says_plan(&self, _model: Option<&str>) -> SaysPlan {
        SaysPlan::InSession
    }
    /// The MCP servers in the person’s own settings for it, for every folder:
    /// none of one folder’s, a plugin’s or an account’s.
    /// None of them is started. `None`: it has no such list, or there is no
    /// such program here. Blocking.
    fn own_servers(
        &self,
        _env: &HashMap<String, String>,
        _binary: Option<PathBuf>,
    ) -> anyhow::Result<Option<Vec<own::OwnServer>>> {
        Ok(None)
    }
    /// Whether a chat that is started with the person's `args` can go without
    /// all of `part` (`Given::without`).
    fn can_go_without(&self, _args: &[String], _part: &LeftOut) -> bool {
        self.takes().without
    }
    /// Puts one there. What they say afterwards counts, not this answer: a
    /// program that ran out of time may have done it. No key is on a command
    /// line, but the error may have one in it. Blocking.
    fn add_own_server(
        &self,
        _env: &HashMap<String, String>,
        _binary: Option<PathBuf>,
        _server: &own::OwnServer,
    ) -> anyhow::Result<()> {
        anyhow::bail!("It takes no servers.")
    }
    /// Takes that very one out of them, as above. Another one that has its
    /// name by now stays, where the settings are changed by us.
    fn remove_own_server(
        &self,
        _env: &HashMap<String, String>,
        _binary: Option<PathBuf>,
        _server: &own::OwnServer,
    ) -> anyhow::Result<()> {
        anyhow::bail!("It has no servers.")
    }
    /// Its plugins, and what of the person's is on or off for all of its
    /// chats. `private`: a folder of ours for what it has no word for.
    /// `None`: it has none of that, or isn't on this computer. Blocking.
    fn plugins(
        &self,
        _env: &Arc<HashMap<String, String>>,
        _binary: Option<PathBuf>,
        _private: &Path,
    ) -> Option<Box<dyn plugins::Plugins>> {
        None
    }
    /// Slash commands and skills for `cwd`, without a session. Blocking
    /// (may start the CLI briefly). Empty = they come with the session.
    fn list_commands(
        &self,
        _env: &HashMap<String, String>,
        _binary: Option<PathBuf>,
        _cwd: &str,
        _files: ProjectFiles,
    ) -> anyhow::Result<Vec<loft_protocol::SlashCommandInfo>> {
        Ok(Vec::new())
    }
    /// Whether `binary` starts and speaks this agent's language, without a
    /// conversation and also when nobody is signed in: asked of a new version
    /// before open chats move to it. Blocking (starts the CLI briefly).
    fn starts(&self, _env: &HashMap<String, String>, _binary: &Path) -> anyhow::Result<()> {
        Ok(())
    }
    /// Whether the agent is known to keep its own copy of a chat that is
    /// deleted here: it has no way to delete one. Unknown is `false`: what
    /// [`Self::delete_chats`] says is remembered.
    fn keeps_chats(&self) -> bool {
        true
    }
    /// Whether the agent is known to delete its own copy when it is asked
    /// to. Unknown is `false` here too.
    fn deletes_chats(&self) -> bool {
        false
    }
    /// Have the agent delete its own copies of chats (`native_session_id`),
    /// through what it has for that: its files are never touched. Blocking
    /// (starts the CLI once). For each whether it did, also when it had none
    /// any more: fewer, if it stopped answering at the next one. `Ok(None)`:
    /// it can't delete chats.
    fn delete_chats(
        &self,
        _env: &HashMap<String, String>,
        _binary: Option<PathBuf>,
        _ids: &[String],
    ) -> anyhow::Result<Option<Vec<anyhow::Result<()>>>> {
        Ok(None)
    }
    /// Account plan limits, without starting or resuming a thread session.
    /// Blocking (may run the CLI briefly; uses no tokens). `Ok(None)` when
    /// this agent doesn't report plan limits.
    fn plan_limits(
        &self,
        _env: &HashMap<String, String>,
        _binary: Option<PathBuf>,
    ) -> anyhow::Result<Option<serde_json::Value>> {
        Ok(None)
    }
    /// The accounts it is signed in to, as its program says it. Blocking, as
    /// `plan_limits`. `Ok(None)` when it has no such list.
    fn accounts(
        &self,
        _env: &HashMap<String, String>,
        _binary: Option<PathBuf>,
    ) -> anyhow::Result<Option<Vec<loft_protocol::AgentAccount>>> {
        Ok(None)
    }

    /// Have an agent that keeps a key itself take `key` in the place of its
    /// account, or give up the one it has: with none it stays as it is.
    /// Blocking. What it says when that fails may have the key in it.
    fn take_key(
        &self,
        _env: &HashMap<String, String>,
        _binary: Option<PathBuf>,
        _key: Option<&loft_protocol::SecretString>,
    ) -> anyhow::Result<()> {
        anyhow::bail!("it keeps no key")
    }

    /// The chats the agent keeps itself, also those of its terminal: some of
    /// them, those after `after` (an earlier page's `next`). Blocking (may
    /// start the CLI briefly; nothing of the agent's is changed).
    /// [`earlier::ListsNone`]: it has no way to say.
    fn earlier_chats(
        &self,
        _env: &HashMap<String, String>,
        _binary: Option<PathBuf>,
        _after: Option<&str>,
    ) -> anyhow::Result<loft_protocol::EarlierPage> {
        Err(earlier::ListsNone.into())
    }
    /// What was said in one of them, which ran in `cwd`. Blocking, as above.
    /// `files`: what the agent does with that folder's own files, if it has
    /// to start there. [`earlier::Gone`]: it doesn't have it any more.
    fn earlier_chat(
        &self,
        _env: &HashMap<String, String>,
        _binary: Option<PathBuf>,
        _id: &str,
        _cwd: &Path,
        _files: ProjectFiles,
    ) -> anyhow::Result<earlier::Past> {
        Err(earlier::ListsNone.into())
    }
    /// Whether an earlier chat goes on in the folder it is given, where its
    /// own is gone. OpenCode stays in the old one, whatever it is told.
    fn goes_on_elsewhere(&self) -> bool {
        false
    }
    /// Whether [`Harness::earlier_chat`] starts the agent in the chat's own
    /// folder, where that folder's files could have it do something.
    fn reads_earlier_chats_in_their_folder(&self) -> bool {
        false
    }
}

#[cfg(test)]
mod tests {
    use super::ToolImage;
    use serde_json::json;

    #[test]
    fn picture_blocks_of_every_protocol() {
        let png = |data: &str| ToolImage {
            mime: "image/png".into(),
            data: data.into(),
        };
        // MCP and ACP.
        let mcp = json!({"type": "image", "data": "AAA", "mimeType": "image/png"});
        assert_eq!(ToolImage::from_block(&mcp), Some(png("AAA")));
        // Anthropic's (Claude Code's tool results).
        let anthropic = json!({"type": "image",
            "source": {"type": "base64", "data": "BBB", "media_type": "image/png"}});
        assert_eq!(ToolImage::from_block(&anthropic), Some(png("BBB")));
        // Not pictures agents take, or not pictures at all.
        for other in [
            json!({"type": "image", "data": "CCC", "mimeType": "image/svg+xml"}),
            json!({"type": "image", "data": "", "mimeType": "image/png"}),
            json!({"type": "text", "text": "hi"}),
        ] {
            assert_eq!(ToolImage::from_block(&other), None, "{other}");
        }
    }
}
