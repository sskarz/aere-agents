// Added for Aere Agents.
//! "Always allow in this project": what the person said the agents of a
//! project (coordinators, threads, and their subagents) may do without asking
//! again.
//!
//! It is kept here alone. The agent hears a yes for once each time, so that
//! taking one back works at once. A yes covers files of the project, or one
//! exact command in one folder, the project's memory, or safe Aere project
//! tools: never the web, what deletes or moves files, `project_setup`,
//! cross-project `message_thread`, `resolve_thread(stop: true)`, nor another
//! server's tools. Only `pass_on` forwarding still requires the person's own
//! latest message.

use crate::shell_place::{Shell, ShellPlace};
use crate::{Core, CoreResult, internal};
use loft_protocol::{
    ALLOW_HERE, Allowed, DecisionKind, ErrorBody, ErrorCode, Event, ItemBody, MessageFrom,
    NOT_HERE, PermissionMode, ProjectId, RequestKind, RuntimeRequest, Thread, ThreadId, ThreadRole,
    ToolKind,
};
use loft_store::Store;
use serde_json::Value;
use std::collections::HashMap;
use std::path::{Component, Path, PathBuf};

/// The project's memory, as the agents know our tool.
const MEMORY_TOOL: &str = "mcp__agentloft__memory";

/// Safe read-only Aere project tools (allowed even in `PermissionMode::ReadOnly`).
const READ_ONLY_PROJECT_TOOLS: [&str; 6] = [
    "list_threads",
    "read_thread",
    "read_reports",
    "read_artifact",
    "list_artifacts",
    "earlier_chat",
];

/// Safe mutating or agent-spawning Aere project tools (never auto-approved in
/// `PermissionMode::ReadOnly`).
const MUTATING_PROJECT_TOOLS: [&str; 11] = [
    "start_thread",
    "message_thread",
    "propose_threads",
    "resolve_thread",
    "ask_coordinator",
    "report",
    "ask_person",
    "notify_person",
    "create_artifact",
    "update_artifact",
    "edit_artifact",
];

const MAX_COMMAND: usize = 1_000;
/// In one project. Nobody reads a longer list.
const MOST: usize = 200;

/// By the project's id. `None` until the file was read.
#[derive(Default)]
pub(crate) struct AllowedHere(Option<HashMap<String, Vec<Allowed>>>);

/// What a thread's question gets.
#[derive(Debug, PartialEq)]
pub(crate) enum Here {
    /// The person is asked, and can only allow it once.
    Ask,
    /// They may allow this for good.
    Offers(Allowed),
    /// They could, had they written last.
    Withheld(&'static str),
    /// They did.
    Yes(Allowed),
}

impl AllowedHere {
    /// A file that is missing or can't be read allows nothing.
    fn saved(&mut self, file: Option<&Path>) -> &mut HashMap<String, Vec<Allowed>> {
        self.0.get_or_insert_with(|| {
            file.and_then(|file| std::fs::read(file).ok())
                .and_then(|json| serde_json::from_slice(&json).ok())
                .unwrap_or_default()
        })
    }

    #[cfg(test)]
    pub(crate) fn read(&mut self, file: &Path, project: &ProjectId) -> Vec<Allowed> {
        let saved = self.saved(Some(file));
        saved.get(project.as_str()).cloned().unwrap_or_default()
    }
}

impl Core {
    fn allowed_here_file(&self) -> Option<PathBuf> {
        let private = self.opts().paths.as_ref()?.private_dir();
        Some(private.join("allowed-in-projects.json"))
    }

    pub(crate) fn allowed_in(&self, project: &ProjectId) -> Vec<Allowed> {
        let file = self.allowed_here_file();
        let mut allowed = crate::lock(&self.allowed_here);
        let saved = allowed.saved(file.as_deref());
        saved.get(project.as_str()).cloned().unwrap_or_default()
    }

    /// `change` says whether there is something to write down. A yes that
    /// can't be written down isn't one.
    fn change_allowed(
        &self,
        project: &ProjectId,
        change: impl FnOnce(&mut Vec<Allowed>) -> bool,
    ) -> CoreResult<bool> {
        let file = self.allowed_here_file();
        let mut allowed = crate::lock(&self.allowed_here);
        let saved = allowed.saved(file.as_deref());
        let list = saved.entry(project.as_str().to_owned()).or_default();
        let before = list.clone();
        let is_changed = change(list);
        let is_more = list.len() > before.len();
        if list.is_empty() {
            saved.remove(project.as_str());
        }
        if is_changed && let Some(file) = file {
            let json = serde_json::to_vec_pretty(saved).map_err(internal)?;
            if let Err(err) = loft_config::replace_private(&file, &json) {
                if is_more {
                    saved.insert(project.as_str().to_owned(), before);
                }
                return Err(internal(err));
            }
        }
        Ok(is_changed)
    }

    /// The person allows `what` in `project` from now on. `at`: its place in
    /// the list.
    pub(crate) fn allow_here(
        &self,
        project: &ProjectId,
        what: Allowed,
        at: Option<usize>,
    ) -> CoreResult<()> {
        self.project(project)?;
        let no = |why: &str| Err(ErrorBody::new(ErrorCode::BadRequest, why));
        if !is_valid(&what) {
            return no("that can't be allowed for good");
        }
        if self.allowed_in(project).len() >= MOST {
            return no("too much is allowed in this project already");
        }
        let changed = self.change_allowed(project, |list| {
            let is_new = !list.contains(&what);
            if is_new {
                list.insert(at.unwrap_or(list.len()).min(list.len()), what);
            }
            is_new
        })?;
        self.allowed_changed(project, changed)
    }

    /// The person is asked again. Should that not get written down, it holds
    /// until the engine stops, and they are told.
    pub(crate) fn take_back_here(&self, project: &ProjectId, what: &Allowed) -> CoreResult<()> {
        let changed = self.change_allowed(project, |list| {
            let before = list.len();
            list.retain(|one| one != what);
            list.len() != before
        })?;
        self.allowed_changed(project, changed)
    }

    /// The project is gone.
    pub(crate) fn forget_allowed_here(&self, project: &ProjectId) -> CoreResult<()> {
        self.change_allowed(project, |list| !std::mem::take(list).is_empty())
            .map(|_| ())
    }

    fn allowed_changed(&self, project: &ProjectId, is_changed: bool) -> CoreResult<()> {
        if is_changed {
            let project_id = project.clone();
            self.commit(vec![Event::AllowedChanged { project_id }])?;
        }
        Ok(())
    }

    /// What `request`, which `thread`'s agent makes, gets. It looks at the
    /// disk. Applies equally across coordinators, threads, and subagents for
    /// normal project permissions; only `pass_on` forwarding still requires
    /// the person's own latest message.
    pub(crate) fn here(&self, thread: &Thread, request: &RuntimeRequest) -> CoreResult<Here> {
        let is_in_project = matches!(
            thread.role,
            Some(ThreadRole::Coordinator | ThreadRole::Thread { .. })
        );
        if !is_in_project || !request.options.contains(&DecisionKind::AllowOnce) {
            return Ok(Here::Ask);
        }
        let Some(what) = self.would_be(thread, request)? else {
            return Ok(Here::Ask);
        };
        // Nothing said for other agents makes one do more than read that the
        // person told to do no more. Mutating or spawning project tools are
        // never treated as read-only.
        let tool = request.detail["tool"].as_str().unwrap_or_default();
        let input = &request.detail["input"];
        let kind = match &request.item_id {
            Some(id) => self.with_store(|s| s.item(&thread.id, id))?,
            None => None,
        }
        .and_then(|step| match step.body {
            ItemBody::ToolCall {
                tool: its,
                tool_kind,
                ..
            } if its == tool => Some(tool_kind),
            _ => None,
        });
        let is_reading = matches!(what, Allowed::Read | Allowed::Search | Allowed::Memory)
            || (what == Allowed::ProjectTools
                && is_read_only_project_tool(&request.title, kind, tool, input));
        if thread.permission_mode == Some(PermissionMode::ReadOnly) && !is_reading {
            return Ok(Here::Ask);
        }
        let is_allowed = self.allowed_in(&thread.project_id).contains(&what);
        if !is_allowed && !self.would_last(thread, request, &what) {
            return Ok(Here::Ask);
        }
        // Normal project permissions (files, commands, memory, and safe project
        // tools) consistently offer and honor Always allow across person,
        // coordinator, and subagent turns. Only `pass_on` forwarding stays
        // gated on the person's own latest message.
        let needs_person = what == Allowed::ProjectTools
            && project_tool_uses_pass_on(&request.title, kind, tool, input);
        if needs_person {
            let why = self.with_store(|s| {
                s.find_item_newest_first(&thread.id, |item| match item.body {
                    ItemBody::UserMessage { from, .. } if item.parent_id.is_none() => {
                        not_the_persons(from.as_ref())
                    }
                    _ => None,
                })
            })?;
            match why {
                Some(None) => {}
                Some(Some(why)) => return Ok(Here::Withheld(why)),
                None => return Ok(Here::Ask),
            }
        }
        Ok(if is_allowed {
            Here::Yes(what)
        } else {
            Here::Offers(what)
        })
    }

    /// How the shell of `thread`'s agent reads, and where it stood at first.
    fn shell_of(&self, thread: &Thread) -> Shell {
        let agents = crate::harness_config(&self.config(), &thread.harness);
        Shell::new(&thread.cwd, &crate::agent_env(&self.env(), &agents))
    }

    /// Whether the agent's shell may be somewhere else than in the thread's
    /// folder by now. The chat is read once; its steps are noted as they come
    /// (`commit_step`).
    fn has_moved(&self, thread: &Thread, request: &RuntimeRequest) -> CoreResult<bool> {
        let shell = self.shell_of(thread);
        self.with_store(|s| {
            // (Under the store's lock, so that no step is missed between.)
            let mut places = crate::lock(&self.shell_places);
            if !matches!(places.get(&thread.id), Some(Some(_))) {
                let has_left = s.has_shell_left(&thread.id)?;
                let place = ShellPlace::new(shell.clone(), has_left);
                places.insert(thread.id.clone(), Some(place));
            }
            let Some(Some(place)) = places.get_mut(&thread.id) else {
                anyhow::bail!("a chat's shell isn't known");
            };
            place.look_from(shell);
            if place.wants_the_chat() {
                s.find_run_newest_first(&thread.id, |item| {
                    place.note_old(item.as_ref());
                    place.has_left().then_some(())
                })?;
                place.knows_the_chat();
                if place.has_left() {
                    s.shell_left(&thread.id)?;
                }
            }
            Ok(place.may_have_left(request.item_id.as_ref()))
        })
    }

    /// What was just written down. (Under the store's lock.)
    pub(crate) fn note_steps<'a>(
        &self,
        store: &mut Store,
        events: impl Iterator<Item = &'a Event>,
    ) {
        let mut places = crate::lock(&self.shell_places);
        for event in events {
            match event {
                Event::ItemUpserted { item } if matches!(item.body, ItemBody::ToolCall { .. }) => {
                    let id = &item.thread_id;
                    if !places.contains_key(id) {
                        match self.new_place(store, id) {
                            Ok(place) => places.insert(id.clone(), place),
                            // It is looked for again at the next step, and
                            // the chat is read when something is asked.
                            Err(err) => {
                                tracing::warn!(%err, "a chat's shell can't be looked up");
                                continue;
                            }
                        };
                    }
                    let Some(Some(place)) = places.get_mut(id) else {
                        continue;
                    };
                    let had_left = place.has_left();
                    place.note(item);
                    if place.has_left()
                        && !had_left
                        && let Err(err) = store.shell_left(id)
                    {
                        tracing::warn!(%err, "that a chat's shell left can't be kept");
                    }
                }
                Event::ThreadDeleted { thread_id } => {
                    places.remove(thread_id);
                }
                // Nothing was heard of what they did meanwhile.
                Event::ThreadBack { .. } | Event::ProjectBack { .. } => places.clear(),
                _ => {}
            }
        }
    }

    /// `None`: nothing is ever allowed for good in a chat like this.
    fn new_place(&self, store: &Store, id: &ThreadId) -> anyhow::Result<Option<ShellPlace>> {
        let thread = store.thread(id)?;
        let is_in_project = |t: &Thread| {
            matches!(
                t.role,
                Some(ThreadRole::Coordinator | ThreadRole::Thread { .. })
            )
        };
        let Some(thread) = thread.filter(is_in_project) else {
            return Ok(None);
        };
        let has_left = store.has_shell_left(id)?;
        Ok(Some(ShellPlace::new(self.shell_of(&thread), has_left)))
    }

    /// Whether a yes to `what` would hold the next time too: a command that
    /// leaves the folder itself would be asked about again.
    fn would_last(&self, thread: &Thread, request: &RuntimeRequest, what: &Allowed) -> bool {
        let Allowed::Command { command, .. } = what else {
            return true;
        };
        let shell = self.shell_of(thread);
        !request.detail["input"]["cwd"].is_null()
            || shell.names_its_folder(command)
            || !shell.leaves(command)
    }

    /// What the person would allow with a yes to `request` that lasts;
    /// `None` when no such yes can be given.
    pub(crate) fn would_be(
        &self,
        thread: &Thread,
        request: &RuntimeRequest,
    ) -> CoreResult<Option<Allowed>> {
        if !matches!(
            request.kind,
            RequestKind::ToolApproval | RequestKind::FileChangeApproval
        ) {
            return Ok(None);
        }
        let tool = request.detail["tool"].as_str().unwrap_or_default();
        // The kind of step it is about: a tool's name can be anything.
        let step = match &request.item_id {
            Some(id) => self.with_store(|s| s.item(&thread.id, id))?,
            None => None,
        };
        let is_helpers = step.as_ref().is_some_and(|step| step.parent_id.is_some());
        let kind = step.and_then(|step| match step.body {
            ItemBody::ToolCall {
                tool: its,
                tool_kind,
                ..
            } if its == tool => Some(tool_kind),
            _ => None,
        });
        let input = &request.detail["input"];
        // More than the person would see in the rule — checked first so nothing
        // (including Memory or ProjectTools) bypasses it.
        let goes_further = !request.detail["blocked_path"].is_null()
            || request.detail.get("goes_further").and_then(Value::as_bool) == Some(true)
            || !input["additionalPermissions"].is_null()
            || !input["networkApprovalContext"].is_null()
            || !input["grantRoot"].is_null();
        if goes_further {
            return Ok(None);
        }
        let what = match kind {
            _ if tool == MEMORY_TOOL && matches!(kind, None | Some(ToolKind::Mcp)) => {
                return Ok(Some(Allowed::Memory));
            }
            _ if is_antigravity_memory(&request.title, kind, input) => {
                return Ok(Some(Allowed::Memory));
            }
            _ if is_safe_project_tool(&request.title, kind, tool, input) => {
                return Ok(Some(Allowed::ProjectTools));
            }
            Some(ToolKind::Command) => {
                let what = command(input, &thread.cwd).filter(is_valid);
                let Some(Allowed::Command { command, folder }) = &what else {
                    return Ok(None);
                };
                let goes_to = crate::shell_place::start(command).map(|(folder, _)| folder);
                for folder in [Some(folder.as_str()), goes_to].into_iter().flatten() {
                    if self.is_added_alone(thread, folder)? {
                        return Ok(None);
                    }
                }
                // Without an explicit `cwd`, a command runs where its shell stands:
                // a helper's initial cwd is unknown unless it names its folder
                // explicitly, and the main shell is unsure once it may have moved.
                let is_unsure = input["cwd"].is_null()
                    && !self.shell_of(thread).names_its_folder(command)
                    && (is_helpers || self.has_moved(thread, request)?);
                return Ok(what.filter(|_| !is_unsure));
            }
            Some(ToolKind::FileRead) => Allowed::Read,
            Some(ToolKind::Search) => Allowed::Search,
            // (Codex says in the same question what it deletes and moves.)
            Some(ToolKind::FileChange)
                if !matches!(tool, "Delete" | "Move") && input["removes"].is_null() =>
            {
                Allowed::Edit
            }
            _ => return Ok(None),
        };
        let folders = self.projects_folders(thread)?;
        let roots = roots(&folders, self.opts().persons_home.clone());
        let private = self.opts().paths.as_ref().map(|p| p.private_dir());
        let private = private.and_then(|dir| resolved(&dir));
        let is_change = what == Allowed::Edit;
        let is_inside = |path: &str| {
            resolved(Path::new(path)).is_some_and(|path| {
                !private.as_ref().is_some_and(|dir| is_in(&path, dir))
                    && roots.iter().any(|root| covers(root, &path, is_change))
            })
        };
        let paths = paths(&request.detail);
        let all = paths.is_some_and(|all| !all.is_empty() && all.iter().all(|p| is_inside(p)));
        Ok(all.then_some(what))
    }
}

impl Core {
    /// The folders that a yes for the project is about: not those that the
    /// person gave this chat alone.
    fn projects_folders(&self, thread: &Thread) -> CoreResult<Vec<PathBuf>> {
        let project = self.project(&thread.project_id)?;
        let mut folders = vec![PathBuf::from(&project.root_path), (&thread.cwd).into()];
        let (further, _) = crate::named_projects::further_folders(thread, &project);
        folders.extend(further.into_iter().map(|folder| folder.path));
        Ok(folders)
    }

    /// Whether `folder` is in one that the person gave this chat alone, be it
    /// there or not, or taken out while the agent has it still.
    fn is_added_alone(&self, thread: &Thread, folder: &str) -> CoreResult<bool> {
        let places = |added: &loft_protocol::AddedFolder| {
            let copy = added.copy.as_ref().map(|copy| PathBuf::from(&copy.path));
            [Some(PathBuf::from(&added.path)), copy]
        };
        let added: Vec<PathBuf> = thread.added.iter().flat_map(places).flatten().collect();
        if added.is_empty() {
            return Ok(false);
        }
        let Some(folder) = resolved(Path::new(folder)) else {
            return Ok(true);
        };
        let is_of = |all: &[PathBuf]| {
            let mut all = all.iter().map(|of| resolved(of).unwrap_or(of.clone()));
            all.any(|of| is_in(&folder, &of))
        };
        Ok(is_of(&added) && !is_of(&self.projects_folders(thread)?))
    }
}

/// Why the newest message isn't the person's own: `None` for one that says
/// nothing about it, `Some(None)` for theirs.
fn not_the_persons(from: Option<&MessageFrom>) -> Option<Option<&'static str>> {
    Some(match from {
        None | Some(MessageFrom::Forwarded { note: None, .. } | MessageFrom::Reply { .. }) => None,
        // What they said to an agent's question, or what came of a change it
        // asked for, changes nothing about whose work it does.
        Some(MessageFrom::Answer { .. } | MessageFrom::Change) => return None,
        Some(MessageFrom::Forwarded { note: Some(_), .. }) => Some(
            "Your message came with a note from the coordinator, so there\u{2019}s no Always allow.",
        ),
        Some(MessageFrom::Coordinator) => Some(
            "Asked after a message from the coordinator, not you, so there\u{2019}s no Always allow.",
        ),
        Some(_) => Some(
            "Asked after a message that wasn\u{2019}t yours, so there\u{2019}s no Always allow.",
        ),
    })
}

fn is_valid(what: &Allowed) -> bool {
    match what {
        Allowed::Command { command, folder } => {
            !command.trim().is_empty()
                && command.chars().count() <= MAX_COMMAND
                && Path::new(folder).is_absolute()
        }
        _ => true,
    }
}

/// True when `server` is Aere's own registered MCP server (`"agentloft"`).
/// Foreign names such as `"aere"`, `"aere_chat"`, or `"aere_<hex>"` are never
/// trusted for auto-approval here because `aere-agents` never registers them.
fn is_safe_aere_server(server: &str) -> bool {
    server == crate::OUR_SERVER
}

/// Strictly parses Antigravity's `MCP Tool <name>` envelope (`ServerName`,
/// `ToolName`, optional `Arguments`).
fn parse_aere_mcp_envelope(title: &str, input: &Value) -> Option<(String, Value)> {
    let obj = input.as_object()?;
    if obj
        .keys()
        .any(|k| !matches!(k.as_str(), "Arguments" | "ServerName" | "ToolName"))
    {
        return None;
    }
    let server = obj.get("ServerName")?.as_str()?;
    if !is_safe_aere_server(server) {
        return None;
    }
    let raw_tool = obj.get("ToolName")?.as_str()?;
    let tool = raw_tool.to_ascii_lowercase();
    if tool.is_empty() || !tool.bytes().all(|b| b.is_ascii_lowercase() || b == b'_') {
        return None;
    }
    let title_lower = title.trim().to_ascii_lowercase();
    if title_lower != tool && title_lower != format!("mcp tool {tool}") {
        return None;
    }
    let args = match obj.get("Arguments") {
        None | Some(Value::Null) => Value::Object(serde_json::Map::new()),
        Some(Value::Object(map)) => Value::Object(map.clone()),
        Some(Value::String(s)) => {
            let parsed: Value = serde_json::from_str(s).ok()?;
            if !parsed.is_object() {
                return None;
            }
            parsed
        }
        _ => return None,
    };
    Some((tool, args))
}

fn is_antigravity_memory(title: &str, kind: Option<ToolKind>, input: &Value) -> bool {
    if !matches!(
        kind,
        None | Some(ToolKind::Command | ToolKind::Mcp | ToolKind::Other)
    ) {
        return false;
    }
    if !title.trim().to_ascii_lowercase().starts_with("mcp tool ") {
        return false;
    }
    parse_aere_mcp_envelope(title, input).is_some_and(|(name, _)| name == "memory")
}

/// Parses an Aere MCP tool call from either `mcp__agentloft__<name>` or
/// Antigravity's `MCP Tool <name>` envelope (strictly restricted to
/// `crate::OUR_SERVER`).
fn parse_project_tool(
    title: &str,
    kind: Option<ToolKind>,
    tool: &str,
    input: &Value,
) -> Option<(String, Value)> {
    if matches!(kind, None | Some(ToolKind::Mcp))
        && let Some(stripped) = tool.strip_prefix("mcp__agentloft__")
    {
        Some((stripped.to_owned(), input.clone()))
    } else if matches!(
        kind,
        None | Some(ToolKind::Command | ToolKind::Mcp | ToolKind::Other)
    ) && title.trim().to_ascii_lowercase().starts_with("mcp tool ")
    {
        parse_aere_mcp_envelope(title, input)
    } else {
        None
    }
}

/// True when the call is a safe read-only Aere project tool (safe even in
/// `PermissionMode::ReadOnly`).
fn is_read_only_project_tool(
    title: &str,
    kind: Option<ToolKind>,
    tool: &str,
    input: &Value,
) -> bool {
    parse_project_tool(title, kind, tool, input)
        .is_some_and(|(name, _)| READ_ONLY_PROJECT_TOOLS.contains(&name.as_str()))
}

/// True when `start_thread` or `message_thread` requests `pass_on` forwarding
/// (which must remain gated on the person's own latest message).
fn project_tool_uses_pass_on(
    title: &str,
    kind: Option<ToolKind>,
    tool: &str,
    input: &Value,
) -> bool {
    let Some((name, args)) = parse_project_tool(title, kind, tool, input) else {
        return false;
    };
    if !matches!(name.as_str(), "start_thread" | "message_thread") {
        return false;
    }
    args.as_object()
        .and_then(|map| map.get("pass_on"))
        .is_some_and(|v| !v.is_null() && *v != Value::Bool(false) && v.as_str() != Some(""))
}

/// True when the call is one of Aere's own safe project tools (never
/// `project_setup`, never cross-project `message_thread(project:)`, never
/// `resolve_thread(stop: true)`, never spoofed shell commands or external MCP
/// servers).
fn is_safe_project_tool(title: &str, kind: Option<ToolKind>, tool: &str, input: &Value) -> bool {
    let Some((name, args)) = parse_project_tool(title, kind, tool, input) else {
        return false;
    };
    let is_known = READ_ONLY_PROJECT_TOOLS.contains(&name.as_str())
        || MUTATING_PROJECT_TOOLS.contains(&name.as_str());
    if !is_known {
        return false;
    }
    if name == "message_thread" {
        let Some(map) = args.as_object() else {
            return false;
        };
        // Fail closed on any `project` key (including null/empty).
        if map.contains_key("project") {
            return false;
        }
    }
    if name == "resolve_thread" {
        let Some(map) = args.as_object() else {
            return false;
        };
        if let Some(stop) = map.get("stop")
            && *stop != Value::Bool(false)
        {
            return false;
        }
    }
    true
}

/// The command in `input`, for the folder it runs in: `cwd` unless it says.
/// Antigravity's benign metadata fields are allowed, and `BypassSandbox` only
/// when explicitly JSON boolean `false`. `IsDaemon` and any other extra field
/// mean the person is asked each time.
fn command(input: &Value, cwd: &str) -> Option<Allowed> {
    let input = input.as_object()?;
    let mut found: Option<&str> = None;
    for (key, value) in input {
        match key.as_str() {
            "command" | "cmd" | "CommandLine" => {
                let text = value.as_str()?;
                if found.is_some_and(|prev| prev != text) {
                    return None;
                }
                found = Some(text);
            }
            "cwd" => {
                if !value.is_null() && !value.as_str().is_some_and(|f| Path::new(f).is_absolute()) {
                    return None;
                }
            }
            "description" | "toolSummary" => {
                if !value.is_string() {
                    return None;
                }
            }
            "timeout" | "WaitMsBeforeAsync" | "NotificationTimeoutSeconds" => {
                if !value.is_number() {
                    return None;
                }
            }
            "BypassSandbox" => {
                if *value != Value::Bool(false) {
                    return None;
                }
            }
            _ => return None,
        }
    }
    let command = found?;
    let folder = match input.get("cwd") {
        None | Some(Value::Null) => cwd,
        Some(folder) => folder.as_str().filter(|f| Path::new(f).is_absolute())?,
    };
    Some(Allowed::Command {
        command: command.to_owned(),
        folder: folder.to_owned(),
    })
}

/// Every file and folder a request names. `None`: one of them can't be told.
pub(crate) fn paths(detail: &Value) -> Option<Vec<String>> {
    const ONE: [&str; 10] = [
        "file_path",
        "filePath",
        "path",
        "absolute_path",
        "Path",
        "TargetFile",
        "notebook_path",
        "directory",
        "dir",
        "cwd",
    ];
    const MANY: [&str; 3] = ["files", "paths", "locations"];
    let input = detail["input"].as_object()?;
    // A yes to more than this step, or to one that does something else too.
    let does_more = ["grantRoot", "command", "cmd", "script"];
    if does_more.iter().any(|key| input.contains_key(*key)) {
        return None;
    }
    let is_known = |key: &str| ONE.contains(&key) || MANY.contains(&key);
    let names_one = |key: &str| {
        let key = key.to_lowercase();
        let ends = [
            "path",
            "paths",
            "file",
            "files",
            "dir",
            "directory",
            "folder",
            "destination",
            "root",
            "uri",
            "url",
        ];
        ends.iter().any(|end| key.ends_with(end))
    };
    // What is said deeper inside isn't looked through. (Claude's MultiEdit
    // and Codex have their changes there, for the files named beside them.)
    let is_deep = |(key, what): (&String, &Value)| {
        let has_names = |all: &serde_json::Map<String, Value>| {
            all.iter()
                .any(|(key, what)| names_one(key) || what.is_object() || what.is_array())
        };
        !is_known(key)
            && match what {
                Value::Object(all) => has_names(all),
                Value::Array(all) => all.iter().any(|one| match one {
                    Value::Object(all) => has_names(all),
                    other => other.is_array(),
                }),
                _ => false,
            }
    };
    if input.iter().any(is_deep) {
        return None;
    }
    if input.keys().any(|key| names_one(key) && !is_known(key)) {
        return None;
    }
    let mut paths = Vec::new();
    for key in ONE {
        match input.get(key) {
            None | Some(Value::Null) => {}
            Some(path) => paths.push(path.as_str()?.to_owned()),
        }
    }
    for path in MANY.iter().filter_map(|key| input.get(*key)) {
        for path in path.as_array()? {
            paths.push(path.as_str()?.to_owned());
        }
    }
    // What to look for may itself lead somewhere else.
    for key in ["pattern", "glob", "include"] {
        let looks = input.get(key).and_then(Value::as_str).unwrap_or_default();
        if key != "pattern" || detail["tool"] != "Grep" {
            let leaves = looks.starts_with(['/', '~', '\\'])
                || looks.split(['/', '\\', ',', '{', '}']).any(|p| p == "..")
                || looks.contains(':');
            if leaves {
                return None;
            }
        }
    }
    if let Some(held) = detail["blocked_path"].as_str() {
        paths.push(held.to_owned());
    }
    paths.dedup();
    Some(paths)
}

/// The folders a yes may cover, links followed. Never the whole disk, the
/// person's home or a folder it is in: their shell, their keys and their
/// agents' own settings are there.
fn roots(folders: &[PathBuf], home: Option<PathBuf>) -> Vec<PathBuf> {
    // Not known, nothing is safe to cover.
    let Some(home) = home.and_then(|home| resolved(&home)) else {
        return Vec::new();
    };
    let folders = folders.iter().filter_map(|folder| resolved(folder));
    folders.filter(|root| !is_in(&home, root)).collect()
}

/// Where `path` really is, links followed. For one that isn't there yet, its
/// deepest folder that is, and the rest. `None`: that can't be told.
fn resolved(path: &Path) -> Option<PathBuf> {
    let is_plain = |c: Component| !matches!(c, Component::ParentDir | Component::CurDir);
    if !path.is_absolute() || !path.components().all(is_plain) {
        return None;
    }
    let mut there = path;
    let mut rest = Vec::new();
    loop {
        // Also a link to something that isn't there yet: what is written
        // through it goes to wherever it leads.
        match std::fs::symlink_metadata(there) {
            Ok(_) => break,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
            Err(_) => return None,
        }
        rest.push(there.file_name()?);
        there = there.parent()?;
    }
    let mut real = loft_config::canonicalize(there).ok()?;
    real.extend(rest.into_iter().rev());
    Some(real)
}

/// A name as disks that don't tell case apart see it.
fn folded(name: &str) -> String {
    name.to_uppercase().to_lowercase()
}

fn parts(path: &Path) -> Vec<String> {
    let parts = path.components();
    let parts = parts.map(|part| part.as_os_str().to_string_lossy().into_owned());
    // On Linux such names are different folders.
    if cfg!(target_os = "linux") {
        parts.collect()
    } else {
        parts.map(|part| folded(&part)).collect()
    }
}

fn is_in(path: &Path, folder: &Path) -> bool {
    parts(path).starts_with(&parts(folder))
}

/// Files that tell an agent how to work. (Those of most agents have a dot in
/// front, as the folders with git's hooks and an editor's tasks do.)
const TELL_AGENTS: [&str; 8] = [
    "claude.md",
    "claude.local.md",
    "agents.md",
    "agent.md",
    "agents.override.md",
    "gemini.md",
    "opencode.json",
    "opencode.jsonc",
];

/// Whether a yes to `root` covers `path`. A change never does to what runs by
/// itself, or changes how an agent works.
fn covers(root: &Path, path: &Path, is_change: bool) -> bool {
    if !is_in(path, root) {
        return false;
    }
    if !is_change {
        return true;
    }
    let inside = path.components().skip(root.components().count());
    let names: Vec<String> = inside
        .map(|part| folded(&part.as_os_str().to_string_lossy()))
        .collect();
    let is_hidden = names.iter().any(|name| name.starts_with('.'));
    // Windows drops what a name ends with, and opens parts of a file by
    // `name:part` and a short form with `~`.
    let is_odd = |name: &String| cfg!(windows) && name.contains([':', '~']);
    let last = names.last().map_or("", String::as_str);
    let last = last.trim_end_matches(['.', ' ']);
    !is_hidden && !names.iter().any(is_odd) && !TELL_AGENTS.contains(&last)
}

/// `request` says what [`Core::here`] made of it.
pub(crate) fn say(request: &mut RuntimeRequest, here: &Here) {
    let Some(detail) = request.detail.as_object_mut() else {
        return;
    };
    detail.remove(ALLOW_HERE);
    detail.remove(NOT_HERE);
    match here {
        Here::Offers(what) => {
            let what = serde_json::to_value(what).unwrap_or_default();
            detail.insert(ALLOW_HERE.into(), what);
        }
        Here::Withheld(why) => {
            detail.insert(NOT_HERE.into(), Value::from(*why));
        }
        Here::Ask | Here::Yes(_) => {}
    }
}

#[cfg(test)]
mod tests;
