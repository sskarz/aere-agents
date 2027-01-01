// Changed for Aere Agents.
//! Workbench wire types: file system, diffs, terminals and client calls.

use crate::ids::{ItemId, ProjectId, TerminalId, ThreadId, TurnId};
use base64::Engine as _;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

/// Raw bytes, base64-encoded on the wire.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Bytes(pub Vec<u8>);

impl Serialize for Bytes {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&base64::engine::general_purpose::STANDARD.encode(&self.0))
    }
}

impl<'de> Deserialize<'de> for Bytes {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let s = String::deserialize(d)?;
        base64::engine::general_purpose::STANDARD
            .decode(s.as_bytes())
            .map(Bytes)
            .map_err(serde::de::Error::custom)
    }
}

impl From<Vec<u8>> for Bytes {
    fn from(v: Vec<u8>) -> Self {
        Self(v)
    }
}

/// Where a relative path is resolved. Paths can never escape the root.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(tag = "kind", content = "id", rename_all = "snake_case")]
pub enum FsRoot {
    Project(ProjectId),
    /// The thread's working directory (repo root or its worktree).
    Thread(ThreadId),
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct DirEntry {
    pub name: String,
    /// Relative to the root, `/`-separated.
    pub rel_path: String,
    pub is_dir: bool,
    pub size: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct FileContent {
    pub rel_path: String,
    pub abs_path: String,
    pub size: u64,
    /// Heuristic: contains NUL bytes in the first 8 KiB.
    pub binary: bool,
    /// The file goes on after `bytes`: one answer holds only so much. Ask
    /// again from `offset + bytes.len()` for the rest.
    pub truncated: bool,
    /// Where in the file `bytes` starts. A daemon from before reads could
    /// start anywhere always answers from 0, and says so here.
    #[serde(default, skip_serializing_if = "crate::is_zero")]
    pub offset: u64,
    pub bytes: Bytes,
}

/// Which more of a thread to send (`Request::ThreadItems`).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ItemsPage {
    /// Everything one subagent did: the steps of the call `of`.
    Steps { of: ItemId },
    /// The turns before the item at `ordinal` (whole turns, a page's worth),
    /// as a snapshot carries them.
    Before { ordinal: u64 },
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "kind", content = "turn", rename_all = "snake_case")]
pub enum DiffScope {
    /// Uncommitted changes in the thread's working tree vs `HEAD`.
    WorkingTree,
    /// Changes made during the last finished turn.
    LastTurn,
    /// Everything since the thread's first turn started.
    Thread,
    /// What one turn changed (from its checkpoints).
    Turn(TurnId),
    /// Everything not on the remote yet: from where the branch left its
    /// upstream (else origin's default branch) to the working tree.
    Origin,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct DiffResult {
    pub scope: DiffScope,
    /// Unified diff text (`git diff` format).
    pub patch: String,
    pub files: Vec<DiffFileStat>,
    /// Why there is no diff (not a git repo, no checkpoints yet, …).
    pub note: Option<String>,
    /// What it was compared with, when that is a branch (`origin/main`).
    #[serde(default)]
    pub base: Option<String>,
    /// Files whose changes are too large to show: `patch` has their
    /// headers only.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub omitted: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct DiffFileStat {
    pub path: String,
    pub added: u32,
    pub removed: u32,
    pub binary: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct TerminalInfo {
    pub id: TerminalId,
    /// The reattach key it was opened with, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key: Option<String>,
    pub cwd: String,
    pub shell: String,
    pub cols: u16,
    pub rows: u16,
    pub exited: Option<i32>,
    /// One of the person's other devices uses it now, in a window of this
    /// size.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub is_elsewhere: bool,
}

/// A command a project runs often (`[[actions]]` in its
/// `.aere-agents/config.toml`): a button on its threads and a palette entry.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ProjectAction {
    /// What it is called ("Dev"); a project's actions are told apart by it.
    pub name: String,
    /// Typed into a shell in the thread's folder.
    pub command: String,
    /// Or in this one of the folders that the thread works on together.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub folder: Option<String>,
    /// A Lucide icon name, if the project chose one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    /// A page to show in the browser panel once the command has started.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preview_url: Option<String>,
    /// The person allowed this very command in this project. If not, they
    /// are shown it and asked before it is typed (`Request::AllowCommands`).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub allowed: bool,
}

impl ProjectAction {
    /// What the person allows with a yes to it (`Request::AllowCommands`): the command, in one folder of several.
    pub fn allowed_as(command: &str, folder: Option<&str>) -> String {
        match folder {
            Some(folder) => format!("{folder}: {command}"),
            None => command.to_owned(),
        }
    }
}

/// The reattach key (`Request::TerminalOpen`) of the terminal a thread
/// runs the action called `name` in: one per action, so running it again
/// finds the shell it has. `thread_key` is the thread's own terminal key.
pub fn action_terminal_key(thread_key: &str, name: &str) -> String {
    format!("{thread_key}{ACTION_KEY_MARK}{name}")
}

/// The action's name, if `key` is one of [`action_terminal_key`]'s.
pub fn action_of_terminal_key(key: &str) -> Option<&str> {
    key.split_once(ACTION_KEY_MARK).map(|(_, name)| name)
}

const ACTION_KEY_MARK: &str = "#run:";

/// How much of a thread `ReadThread` returns.
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ReadDetail {
    /// User requests and final answers only.
    #[default]
    Summary,
    /// Plus tool calls (titles and short output).
    Full,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bytes_round_trip_as_base64() {
        let b = Bytes(vec![0, 159, 146, 150, b'h']);
        let json = serde_json::to_string(&b).unwrap();
        assert_eq!(json, "\"AJ+Slmg=\"");
        assert_eq!(serde_json::from_str::<Bytes>(&json).unwrap(), b);
    }

    #[test]
    fn diff_scope_shape() {
        assert_eq!(
            serde_json::to_string(&DiffScope::LastTurn).unwrap(),
            r#"{"kind":"last_turn"}"#
        );
        assert_eq!(
            serde_json::to_string(&DiffScope::Turn(TurnId("t1".into()))).unwrap(),
            r#"{"kind":"turn","turn":"t1"}"#
        );
    }

    #[test]
    fn an_actions_terminal_key_carries_its_name() {
        let key = action_terminal_key("thread:abc", "Dev server");
        // Under the thread's own key, so it is listed, and closed, with it.
        assert!(key.starts_with("thread:abc#"));
        assert_eq!(action_of_terminal_key(&key), Some("Dev server"));
        assert_eq!(action_of_terminal_key("thread:abc"), None);
        assert_eq!(action_of_terminal_key("thread:abc#2"), None);
    }

    #[test]
    fn a_terminal_is_opened_with_or_without_a_command() {
        use crate::Request;
        // As clients before `command` wrote it.
        let old = r#"{"op":"terminal_open","root":{"kind":"thread","id":"t"},"cols":80,"rows":24}"#;
        let Request::TerminalOpen { command, key, .. } = serde_json::from_str(old).unwrap() else {
            panic!()
        };
        assert_eq!((command, key), (None, None));
        let with = Request::TerminalOpen {
            root: FsRoot::Thread(ThreadId("t".into())),
            cols: 80,
            rows: 24,
            key: Some(action_terminal_key("thread:t", "Dev")),
            command: Some("npm run dev".into()),
            folder: Some("site".into()),
        };
        let json = serde_json::to_string(&with).unwrap();
        assert!(json.contains(r#""command":"npm run dev""#), "{json}");
        assert_eq!(serde_json::from_str::<Request>(&json).unwrap(), with);
    }

    #[test]
    fn an_action_leaves_out_what_it_has_not() {
        let action = ProjectAction {
            folder: None,
            name: "Test".into(),
            command: "npm test".into(),
            icon: None,
            preview_url: None,
            allowed: false,
        };
        let json = serde_json::to_string(&action).unwrap();
        assert_eq!(json, r#"{"name":"Test","command":"npm test"}"#);
        assert_eq!(
            serde_json::from_str::<ProjectAction>(&json).unwrap(),
            action
        );
    }
}

/// A speed/service tier a model offers (Codex `model/list` `serviceTiers`).
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct ServiceTierInfo {
    pub id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

/// A model a harness offers (Codex `model/list`, Claude's `initialize`).
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct ModelInfo {
    /// What to pass as the thread's model.
    pub id: String,
    pub display_name: String,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub is_default: bool,
    /// The concrete model an alias stands for (`opus` → `claude-opus-5-5`),
    /// so a thread reporting either matches.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolved_id: Option<String>,
    /// Reasoning efforts the model accepts, lowest first; empty = none.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub efforts: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_effort: Option<String>,
    /// Service tiers ("Speed") the model offers; empty = none.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub service_tiers: Vec<ServiceTierInfo>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_service_tier: Option<String>,
    /// Whom it comes from, where the agent offers those of several
    /// ("OpenCode Go"). `display_name` may start with it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group: Option<String>,
    /// What pays for it, if that is known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pay: Option<crate::Pay>,
}

/// A mode an agent offers for how much it may do, as the agent itself lists
/// it.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct ModeInfo {
    /// The agent's own id for it, for `SetPermissionMode`. `None`: not in
    /// the agent's list, but something it can be started with, picked by its
    /// `level`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// How much it lets the agent do; `None` = not known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub level: Option<crate::PermissionMode>,
    /// It lets the agent do that much, and maybe more without asking: it
    /// never stands for a level that was picked.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub at_least: bool,
}

impl ModeInfo {
    /// Its name, which always tells if it never asks.
    pub fn shown_name(&self) -> String {
        let name = self.name.to_lowercase();
        let tells = matches!(&*name, "full access" | "danger full access");
        if self.level == Some(crate::PermissionMode::FullAccess) && !tells {
            format!("{} (full access)", self.name)
        } else {
            self.name.clone()
        }
    }
}

/// Which of the agent's `modes` a thread is in: the one picked by its `id`,
/// or the one for the `level` picked elsewhere.
pub fn picked_mode<'a>(
    modes: &'a [ModeInfo],
    level: Option<crate::PermissionMode>,
    id: Option<&str>,
) -> Option<&'a ModeInfo> {
    level?;
    match id {
        Some(_) => modes.iter().find(|m| m.id.as_deref() == id),
        None => modes.iter().find(|m| m.level == level && !m.at_least),
    }
}

/// The one of the agent's `modes` that works by itself. A thread whose mode
/// nobody picked is in it, if there is one, also where nobody knows all that it
/// allows: it stands for no level that was picked.
pub fn automatic_mode(modes: &[ModeInfo]) -> Option<&ModeInfo> {
    use crate::PermissionMode::{AcceptEdits, Auto};
    let of = |level| modes.iter().find(|m| m.level == Some(level));
    of(Auto).or_else(|| of(AcceptEdits))
}

/// The level and id of `thread`'s mode, to be looked up in its agent's
/// `modes`. One nobody picked is the agent's automatic one only if it has
/// such a mode; else the agent says what it is in once it runs.
pub fn mode_of<'a>(
    thread: &'a crate::Thread,
    modes: &[ModeInfo],
) -> (Option<crate::PermissionMode>, Option<&'a str>) {
    let unsaid = thread.mode_open && thread.mode_id.is_none();
    if unsaid && !modes.is_empty() && automatic_mode(modes).is_none() {
        return (None, None);
    }
    (thread.permission_mode, thread.mode_id.as_deref())
}

/// Whether a harness's CLI is installed (Settings → Agents, onboarding).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct HarnessStatus {
    pub installed: bool,
    #[serde(default)]
    pub path: Option<String>,
    /// `--version` output, first line.
    #[serde(default)]
    pub version: Option<String>,
    #[serde(default)]
    pub error: Option<String>,
    /// A newer release than the installed one, from the channel the CLI was
    /// installed from (npm, Homebrew, Claude Code's own installer). `None`
    /// when it's up to date or that can't be told.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub update: Option<HarnessUpdate>,
    /// Authentication / sign-in status for this agent CLI.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auth: Option<HarnessAuth>,
    /// It is the one Aere downloaded, and goes with
    /// [`AgentAction::Remove`].
    #[serde(default, skip_serializing_if = "is_false")]
    pub is_ours: bool,
    /// It isn't installed, and [`AgentAction::SetUp`] can change that.
    #[serde(default, skip_serializing_if = "is_false")]
    pub can_be_set_up: bool,
}

fn is_false(value: &bool) -> bool {
    !value
}

/// Sign-in state for an agent CLI (Settings → Agents).
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct HarnessAuth {
    pub signed_in: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account: Option<String>,
    /// Shell command that signs the user in (run in a terminal when clicked).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub login_command: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hint: Option<String>,
    /// [`AgentAction::SignIn`] does it, without a terminal.
    #[serde(default, skip_serializing_if = "is_false")]
    pub in_app: bool,
}

/// What `Request::SetUpAgent` asks for.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "do", rename_all = "snake_case")]
pub enum AgentAction {
    /// Download the agent's own program into Aere's folder, or its newest
    /// version. Answered at once; [`crate::Topic::AgentSetup`] says how far
    /// it is.
    SetUp,
    /// Delete what was downloaded.
    Remove,
    /// Start the agent's own sign-in.
    SignIn {
        /// The person sits at another computer, so its own browser is of no
        /// use to them.
        #[serde(default)]
        from_elsewhere: bool,
    },
    /// The code that the page gave the person.
    Code { code: crate::SecretString },
    /// The way the person picked of [`AgentStep::Choosing`].
    Pick { way: String },
    /// Forget the account (`AgentAccount::id`), or the one there is.
    SignOut {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        account: Option<String>,
    },
    /// Stop what goes on, or take note of what failed.
    Cancel,
}

/// An agent that is being set up or signed in to, or that failed to be.
/// Once it is done it is no longer named.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentSetup {
    pub harness: crate::HarnessId,
    #[serde(flatten)]
    pub step: AgentStep,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "step", rename_all = "snake_case")]
pub enum AgentStep {
    /// `total` is 0 until it is known.
    Downloading {
        done: u64,
        total: u64,
    },
    Unpacking,
    /// Started once, to see that it runs.
    Starting,
    /// The person signs in on a page of the agent's maker.
    SigningIn {
        /// That page. The agent opened it, where it can.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        page: Option<String>,
        /// What to type there.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        code: Option<String>,
        /// The page may give the person a code to bring back
        /// ([`AgentAction::Code`]).
        #[serde(default)]
        takes_code: bool,
    },
    /// The person picks how to sign in ([`AgentAction::Pick`]).
    Choosing {
        ways: Vec<crate::SignInWay>,
    },
    SigningOut,
    Failed {
        reason: String,
        /// Signing in failed, not setting it up.
        #[serde(default)]
        signing_in: bool,
    },
}

impl AgentStep {
    pub fn is_busy(&self) -> bool {
        !matches!(self, Self::Failed { .. })
    }
}

/// A newer release of an agent's CLI (`Request::UpdateHarness` installs it).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct HarnessUpdate {
    /// `0.170.0`.
    pub version: String,
    /// What updating runs (`npm install -g @openai/codex@latest`); `None`
    /// when the install's package manager isn't one Aere Agents can drive.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
}

/// A file uploaded with a message (stored by the daemon): an image, or any
/// other file (a PDF, a document, a video) the agent is given the path of.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Attachment {
    pub name: String,
    /// `image/png`, `image/jpeg`, `image/gif` or `image/webp` for a picture
    /// (`IMAGE_MIMES`); anything else is a file.
    pub mime: String,
    #[serde(default)]
    pub data: Bytes,
    /// A file already on the daemon's disk (local desktop sessions only;
    /// remote sessions may not set this). When set, `data` is ignored and
    /// the daemon validates the path directly without copying the file.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
}

/// An action on a single file in a thread's git working tree.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum GitFileActionKind {
    Stage,
    Unstage,
    Discard,
}

/// A TCP port a thread's terminal or workspace process is listening on.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ListeningPort {
    pub port: u16,
    pub pid: u32,
    pub process: String,
    pub url: String,
}

/// Where a saved prompt template lives.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum PromptScope {
    Project,
    User,
}

/// A reusable prompt template stored as Markdown under
/// `<project>/.aere-agents/prompts/<id>.md` or `<home>/prompts/<id>.md`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct PromptTemplate {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub description: String,
    pub body: String,
    pub scope: PromptScope,
}

/// Detailed status of a single CI check on a pull request.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct PullRequestCheckDetail {
    pub name: String,
    pub state: crate::ChecksState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workflow: Option<String>,
    /// Tail of the failed job log when available (capped for prompt injection).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failed_log: Option<String>,
}

/// A review comment or discussion thread on a pull request.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct PullRequestReviewComment {
    pub id: String,
    pub author: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line: Option<u32>,
    pub body: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    #[serde(default, skip_serializing_if = "crate::is_false")]
    pub resolved: bool,
}

/// Detailed PR inspection returned by `Request::PullRequestDetails`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct PullRequestDetails {
    pub pr: crate::PullRequest,
    #[serde(default)]
    pub checks: Vec<PullRequestCheckDetail>,
    #[serde(default)]
    pub comments: Vec<PullRequestReviewComment>,
}

/// A GitHub issue returned by `Request::ListIssues`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct GitHubIssue {
    pub number: u64,
    pub title: String,
    #[serde(default)]
    pub body: String,
    pub url: String,
    #[serde(default)]
    pub author: String,
    #[serde(default)]
    pub labels: Vec<String>,
    #[serde(default)]
    pub state: String,
}

/// Kind of agent context file discovered by `Request::InspectWorkspaceContext`.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ContextFileKind {
    Rule,
    Skill,
    Config,
}

/// A rule file (`AGENTS.md`, `CLAUDE.md`, …), `SKILL.md` skill, or config file.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ContextFile {
    pub name: String,
    /// Display path or relative path when inside the project.
    pub rel_path: String,
    /// Absolute path on disk (for opening in the viewer).
    pub abs_path: String,
    #[serde(default)]
    pub description: String,
    pub kind: ContextFileKind,
    pub scope: PromptScope,
    pub exists: bool,
    #[serde(default)]
    pub size: u64,
}

/// An MCP server entry discovered in project or user agent configs (values redacted).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct McpServerSummary {
    pub name: String,
    /// Where it was configured (e.g. `.mcp.json`, `~/.claude.json`, `~/.codex/config.toml`).
    pub source: String,
    /// `stdio` or `http` / `sse`.
    pub transport: String,
    /// Executable command or server URL.
    pub target: String,
    /// Configured environment variable names (values are never returned).
    #[serde(default)]
    pub env_keys: Vec<String>,
    pub scope: PromptScope,
}

/// Snapshot of rules, skills, and MCP servers for a project and user home.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct WorkspaceContext {
    #[serde(default)]
    pub rules: Vec<ContextFile>,
    #[serde(default)]
    pub skills: Vec<ContextFile>,
    #[serde(default)]
    pub mcp_servers: Vec<McpServerSummary>,
}

/// A verification gate declared under `[[verify]]` in `.aere-agents/config.toml`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct VerifyCheckSpec {
    pub name: String,
    pub command: String,
}

/// Outcome of running a single `[[verify]]` check on a thread's working tree.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct VerifyCheckResult {
    pub name: String,
    pub command: String,
    pub passed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i32>,
    #[serde(default)]
    pub output: String,
    #[serde(default)]
    pub duration_ms: u64,
}
