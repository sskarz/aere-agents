// Changed for Aere Agents: new here.
//! A project's own MCP servers ("tools") and its agents: `aere-kit` keeps
//! them, `aere-servers` runs them.
//!
//! An agent is given our own program for each tool that is on
//! (`aere-agentsd tool`), which knows its number and nothing else. That one
//! asks here for the tool ([`Core::open_tool`]) and passes on what is said.
//! So the tool's keys and the person's sign-in never leave the engine, and
//! what the agent writes down of how it was started has none in it.
//!
//! Only the person adds, changes, tries or signs in to one.

use crate::thread::ThreadCmd;
use crate::{Core, CoreResult, ErrorBody, ErrorCode, internal, lock};
use aere_kit::{Draft, Found, Held, Keys, Kit, Refusal, Tool};
use aere_servers::check::{self, Checked};
use aere_servers::sign_in::{self, Account, Refused};
use aere_servers::{Ask, Heard, Hooks, Launch, Problem, Renew, Renewal, Server, Stop, Wanted};
use loft_protocol::{
    Event, HarnessId, ProjectId, ProjectTool, Response, ThreadId, ToolDraft, ToolFound, ToolSignIn,
};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, Weak};
use std::time::{Duration, Instant};
use tokio::sync::{oneshot, watch};
use uuid::Uuid;

/// How long a tool that was taken out can be put back.
const PUT_BACK: Duration = Duration::from_secs(120);
const SIGN_IN_WORDS: &str = "You can in the project’s settings.";
pub(crate) const GONE: &str = "This tool isn’t in the project any more.";

type Heed = Box<dyn Fn(Heard) -> bool + Send + Sync>;
type Done = Result<ToolFound, ErrorBody>;
type End = Box<dyn Fn() + Send + Sync>;

/// What is under way with tools.
#[derive(Default)]
pub(crate) struct Servers {
    /// Checks that run.
    pub(crate) checks: Mutex<HashMap<(ProjectId, Uuid), Arc<Stop>>>,
    /// What ends the ones that agents have open: by the tool, and a number
    /// of its own for each agent's.
    pub(crate) open: Mutex<HashMap<Uuid, HashMap<u64, End>>>,
    opened: AtomicU64,
    /// For tests: instead of [`PUT_BACK`].
    pub(crate) put_back: OnceLock<Duration>,
    /// The last draft that was tried, and what came of it: it is saved with
    /// that.
    tried: Mutex<Option<(ProjectId, Draft, Found)>>,
    sign_ins: Mutex<HashMap<Uuid, SignIn>>,
    /// One renewal at a time for each tool: a service gives each key for
    /// that out once, so two at once would end the sign-in.
    renewing: Mutex<HashMap<Uuid, Arc<Mutex<Option<NotRenewed>>>>>,
    /// Held while one moves between a project and agents' own settings.
    pub(crate) moving: Mutex<()>,
    /// How many such moves were begun.
    pub(crate) moves: AtomicU64,
    /// Goes into `AgentsTool::seen`, so that nobody can tell from that what
    /// a server runs.
    pub(crate) salt: std::hash::RandomState,
}

/// The last renewal that didn't work: also the answer for whoever waited for
/// it with the same sign-in.
struct NotRenewed {
    /// The sign-in's header.
    of: String,
    at: Instant,
    why: Refused,
}

/// The last sign-in of a tool that was begun.
struct SignIn {
    stop: Arc<Stop>,
    /// `None`: the person isn't done.
    done: watch::Receiver<Option<Done>>,
    /// Whose page it is, once that is known.
    at: Option<String>,
    /// The person is signed in: now the tool is tried.
    is_in: bool,
}

/// One of a project's tools, open for one agent.
pub struct OpenTool {
    server: Server,
    /// The files it runs from, if it came with a plugin.
    _files: Option<Held>,
    /// Where it stands among the open ones.
    place: Option<(Weak<Core>, Uuid, u64)>,
}

impl std::ops::Deref for OpenTool {
    type Target = Server;
    fn deref(&self) -> &Server {
        &self.server
    }
}

impl Drop for OpenTool {
    fn drop(&mut self) {
        let Some((core, tool, number)) = self.place.take() else {
            return;
        };
        if let Some(core) = core.upgrade() {
            let mut open = lock(&core.servers.open);
            if let Some(of_tool) = open.get_mut(&tool) {
                of_tool.remove(&number);
                if of_tool.is_empty() {
                    open.remove(&tool);
                }
            }
        }
    }
}

/// Stops it when nobody waits for it any more.
struct StopWith(Arc<Stop>);

impl Drop for StopWith {
    fn drop(&mut self) {
        self.0.stop();
    }
}

/// A sign-in whose page isn't there yet: it goes with whoever asked for it.
struct Begins {
    core: Arc<Core>,
    project: ProjectId,
    id: Uuid,
    /// `None`: its page is there, and it goes on by itself.
    stop: Option<Arc<Stop>>,
}

impl Drop for Begins {
    fn drop(&mut self) {
        let Some(stop) = self.stop.take() else { return };
        stop.stop();
        let mut sign_ins = lock(&self.core.servers.sign_ins);
        if (sign_ins.get(&self.id)).is_some_and(|one| Arc::ptr_eq(&one.stop, &stop)) {
            sign_ins.remove(&self.id);
        }
        drop(sign_ins);
        self.core.tools_changed(&self.project);
    }
}

/// Not one of the runtime's threads: it would wait for this one when the
/// daemon ends.
pub(crate) async fn aside<T: Send + 'static>(
    work: impl FnOnce() -> T + Send + 'static,
) -> CoreResult<T> {
    let (tx, rx) = oneshot::channel();
    let run = move || {
        let _ = tx.send(work());
    };
    (std::thread::Builder::new().name("tool".into()))
        .spawn(run)
        .map_err(internal)?;
    rx.await.map_err(internal)
}

pub(crate) fn refused(why: impl Into<String>) -> ErrorBody {
    ErrorBody::new(ErrorCode::Conflict, why)
}

fn stopped(why: impl Into<String>) -> ErrorBody {
    ErrorBody::new(ErrorCode::Stopped, why)
}

fn sign_in_refused(why: &Refused) -> ErrorBody {
    match why {
        Refused::Cancelled => stopped(why.to_string()),
        _ => refused(why.to_string()),
    }
}

pub(crate) fn id_of(id: &str) -> CoreResult<Uuid> {
    Uuid::parse_str(id).map_err(|_| refused(GONE))
}

fn draft_of(draft: ToolDraft) -> CoreResult<Draft> {
    let keys = draft.keys.into_iter();
    let value = |value: loft_protocol::SecretString| value.expose().to_owned();
    Ok(Draft {
        id: id_of(&draft.id)?,
        name: draft.name,
        target: draft.target,
        keys: keys.map(|key| (key.name, key.value.map(value))).collect(),
    })
}

pub(crate) fn found_in(checked: &Checked) -> Found {
    match (&checked.sign_in, &checked.problem) {
        (Some(wanted), why) => Found::Wants {
            wanted: wanted.clone(),
            why: why.clone(),
        },
        (None, Some(why)) => Found::Fails {
            why: why.clone(),
            is_known_at_start: false,
        },
        (None, None) => Found::Works(checked.tools.len() as u32),
    }
}

fn shown_found(checked: Checked) -> ToolFound {
    let tools = checked.tools.iter();
    ToolFound {
        tools: (tools.map(|name| crate::agent_limits::shorten(name, 100))).collect(),
        problem: checked.problem,
        wants_sign_in: checked.sign_in.is_some(),
    }
}

/// Whether they start the same thing.
fn is_same(tool: &Tool, other: &Tool) -> bool {
    (&tool.target, &tool.plugin) == (&other.target, &other.plugin)
}

/// Its headers don't say themselves who asks.
fn may_sign_in(tool: &Tool) -> bool {
    let mut names = tool.key_names.iter();
    tool.is_web() && !names.any(|name| name.eq_ignore_ascii_case("authorization"))
}

fn refused_as(why: &Refused) -> Checked {
    Checked {
        // (The page is where it was: what the tool said of it is kept.)
        sign_in: matches!(why, Refused::SignedOut(_)).then(Wanted::default),
        problem: Some(why.to_string()),
        ..Checked::default()
    }
}

impl Core {
    /// What the agents of a project are given of its tools: how each is
    /// called, and its number.
    pub(crate) fn tools_given(kit: &Kit) -> Result<Vec<(String, Uuid)>, Refusal> {
        let on = kit.tools()?.into_iter().filter(|tool| tool.is_on);
        Ok(on.map(|tool| (tool.server_name(), tool.id)).collect())
    }

    pub(crate) fn shown_tool(&self, tool: Tool) -> ProjectTool {
        let sign_ins = lock(&self.servers.sign_ins);
        let waits = |one: &&SignIn| !one.is_in && one.done.borrow().is_none();
        let waiting = sign_ins.get(&tool.id).filter(waits);
        let (is_waiting, at) = (waiting.is_some(), waiting.and_then(|one| one.at.clone()));
        drop(sign_ins);
        let sign_in = tool.sign_in.as_ref();
        ProjectTool {
            id: tool.id.to_string(),
            is_web: tool.is_web(),
            sign_in: ToolSignIn {
                is_done: sign_in.is_some_and(|sign_in| sign_in.is_done),
                is_wanted: sign_in.is_some_and(|sign_in| sign_in.is_wanted),
                wants_more: sign_in.is_some_and(|sign_in| sign_in.said.more),
                is_waiting,
                at,
            },
            plugin: tool.plugin.map(|part| part.id),
            name: tool.name,
            target: tool.target,
            key_names: tool.key_names,
            is_on: tool.is_on,
            tool_count: tool.tool_count,
            problem: tool.problem,
            moved_from: (tool.origin.into_iter())
                .flat_map(|origin| origin.agents)
                .map(HarnessId)
                .collect(),
        }
    }

    pub(crate) fn tools_changed(&self, project: &ProjectId) {
        let project_id = project.clone();
        if let Err(err) = self.commit(vec![Event::ProjectContextChanged { project_id }]) {
            tracing::warn!(?err, "say that a tool changed");
        }
    }

    fn note(&self, kit: &Kit, project: &ProjectId, tool: &Tool, found: &Found) {
        // (One that is gone has nothing to be noted.)
        if let Ok(true) = kit.note_tool(tool, found) {
            self.tools_changed(project);
        }
    }

    /// What a tool that is a program runs in: what the person's own programs
    /// do, without what is only between us.
    fn tool_env(&self) -> HashMap<String, String> {
        let env = self.env();
        let is_ours = |name: &str| name.starts_with("AGENTLOFT_") || name.starts_with("AERE_");
        let env = env.iter().filter(|(name, _)| !is_ours(name));
        env.map(|(name, value)| (name.clone(), value.clone()))
            .collect()
    }

    /// What starts it, with its keys, and the files it runs from: a copy of
    /// the plugin it came with, which stays for as long as this is kept.
    fn launch(
        &self,
        kit: &Kit,
        project: &ProjectId,
        tool: &Tool,
        keys: &Keys,
        env: &HashMap<String, String>,
    ) -> Result<(Launch, Option<Held>), Refusal> {
        let part = tool.plugin.as_ref().filter(|_| !tool.is_web());
        let files = match part {
            None => None,
            Some(part) => Some(self.plugin_copy(kit, project, &part.id)?),
        };
        let (places, held) = files.unzip();
        let launch = tool.launch(keys, places.as_ref(), path_in(env))?;
        Ok((launch, held))
    }

    // -- for an agent -------------------------------------------------------

    /// One of the project's tools, for the agent of `thread`. Never none: one
    /// that can't be had is a server without tools that says why. Blocking.
    pub fn open_tool(self: &Arc<Self>, thread: &ThreadId, id: &str, heard: Heed) -> OpenTool {
        let without = |server| OpenTool {
            server,
            _files: None,
            place: None,
        };
        let hooks = |heard| Hooks {
            heard,
            told: Box::new(|_| {}),
            renew: None,
        };
        let project = self.load_thread(thread).map(|thread| thread.project_id);
        let place = project.and_then(|project| Ok((self.kit_of(&project)?, project)));
        let tool = (id_of(id).ok()).zip(place.ok()).and_then(|(id, place)| {
            let tool = place.0.tool(id).ok()?;
            Some((tool, place))
        });
        let Some((tool, (kit, project))) = tool else {
            return without(Server::without("The tool", GONE, hooks(heard)));
        };
        if !tool.is_on {
            let why = format!("{} is turned off in this project.", tool.name);
            return without(Server::without(&tool.name, &why, hooks(heard)));
        }
        let env = self.tool_env();
        let keys = kit.keys_of(tool.id);
        let ready = keys
            .and_then(|keys| self.launch(&kit, &project, &tool, &keys, &env))
            .map_err(|why| Problem {
                why: why.0,
                sign_in: None,
                is_open: false,
            });
        let ready = ready.and_then(|(launch, files)| {
            let signed_in = self.signed_in(&kit, &project, &tool, launch);
            let signed_in = signed_in.map_err(|why| Problem {
                sign_in: refused_as(&why).sign_in,
                why: why.to_string(),
                is_open: false,
            });
            signed_in.map(|(launch, renew)| (launch, renew, files))
        });
        let (launch, renew, files) = match ready {
            Ok(ready) => ready,
            Err(problem) => {
                let why = format!("{} couldn’t start: {}", tool.name, problem.why);
                self.tool_told(&kit, &project, thread, &tool, problem);
                return without(Server::without(&tool.name, &why, hooks(heard)));
            }
        };
        let said = {
            let (core, kit) = (Arc::downgrade(self), kit.clone());
            let (project, thread, tool) = (project.clone(), thread.clone(), tool.clone());
            move |problem| {
                if let Some(core) = Weak::upgrade(&core) {
                    core.tool_told(&kit, &project, &thread, &tool, problem);
                }
            }
        };
        // The first thing that comes from it shows that what kept it from
        // starting is over.
        let is_mended = tool.starts_clear_problem.then(AtomicBool::default);
        let is_mended = Arc::new(is_mended);
        let failed = is_mended.clone();
        let (name, id) = (tool.name.clone(), tool.id);
        let (again, was) = (kit.clone(), tool.clone());
        let is_signed_in = renew.as_ref().is_some_and(|renew| renew.is_signed_in);
        let core = Arc::downgrade(self);
        let hears = move |what: Heard| {
            if let Some(is_told) = &*is_mended
                && matches!(what, Heard::Line(_))
                && !is_told.swap(true, Ordering::Relaxed)
                && let Some(core) = core.upgrade()
            {
                core.note(&kit, &project, &tool, &Found::Starts);
            }
            heard(what)
        };
        let told = move |problem| {
            if let Some(is_told) = &*failed {
                is_told.store(true, Ordering::Relaxed);
            }
            said(problem);
        };
        let hooks = Hooks {
            heard: Box::new(hears),
            told: Box::new(told),
            renew,
        };
        let server = Server::open(&name, launch, &env, hooks);
        let Some(end) = server.ender() else {
            return without(server);
        };
        let number = self.servers.opened.fetch_add(1, Ordering::Relaxed);
        let mut open = lock(&self.servers.open);
        open.entry(id).or_default().insert(number, end);
        drop(open);
        // (Turned off, taken out or signed out of while it was opened:
        // nobody else ends it.)
        let is_still = again.tool(id).is_ok_and(|tool| {
            let is_in = tool.sign_in.as_ref().is_some_and(|sign_in| sign_in.is_done);
            tool.is_on && is_same(&tool, &was) && (is_in || !is_signed_in)
        });
        if !is_still {
            self.close_tool(id);
        }
        OpenTool {
            server,
            _files: files,
            place: Some((Arc::downgrade(self), id, number)),
        }
    }

    /// Ends it for every agent that has it open.
    pub(crate) fn close_tool(&self, id: Uuid) {
        let Some(ends) = lock(&self.servers.open).remove(&id) else {
            return;
        };
        // (Each gives a program a moment.)
        for end in ends.into_values() {
            let thread = std::thread::Builder::new().name("tool-end".into());
            if let Err(err) = thread.spawn(end) {
                tracing::warn!(%err, "end a tool");
            }
        }
    }

    /// What a tool says of itself while an agent has it.
    fn tool_told(
        self: &Arc<Self>,
        kit: &Kit,
        project: &ProjectId,
        thread: &ThreadId,
        tool: &Tool,
        problem: Problem,
    ) {
        let (name, why) = (&tool.name, problem.why);
        let words = match (problem.is_open, problem.sign_in) {
            // The agent was told, and may do something about it.
            (true, None) => return,
            (is_open, Some(wanted)) => {
                let found = Found::Wants {
                    wanted,
                    why: (!is_open).then(|| why.clone()),
                };
                self.note(kit, project, tool, &found);
                match is_open {
                    true => format!("{name}: {why} {SIGN_IN_WORDS}"),
                    false => format!(
                        "{name} couldn’t start: {why} {SIGN_IN_WORDS} This chat goes on without it."
                    ),
                }
            }
            (false, None) => {
                let found = Found::Fails {
                    why: why.clone(),
                    is_known_at_start: true,
                };
                self.note(kit, project, tool, &found);
                format!("{name} couldn’t start: {why} This chat goes on without it.")
            }
        };
        // (One that isn't there isn't made for this: the daemon may be ending.)
        if let Some(thread) = lock(&self.threads).get(thread) {
            let _ = thread.send(ThreadCmd::Warn { text: words });
        }
    }

    // -- the person's sign-in -----------------------------------------------

    /// `launch` with the person's sign-in, if there is one, and how to get
    /// the next, or the first. Blocking.
    fn signed_in(
        self: &Arc<Self>,
        kit: &Kit,
        project: &ProjectId,
        tool: &Tool,
        launch: Launch,
    ) -> Result<(Launch, Option<Renew>), Refused> {
        let Launch::Web {
            url,
            headers,
            secrets,
        } = launch
        else {
            return Ok((launch, None));
        };
        let web = |headers| Launch::Web {
            url: url.clone(),
            headers,
            secrets,
        };
        if !may_sign_in(tool) {
            return Ok((web(headers), None));
        }
        let account = self.account(kit, project, tool, &url, None)?;
        let with = move |headers: &std::collections::BTreeMap<String, String>,
                         account: &Account| {
            let mut headers = headers.clone();
            headers.insert("Authorization".into(), account.header());
            headers
        };
        let launch = web(match &account {
            Some(account) => with(&headers, account),
            None => headers.clone(),
        });
        let (core, kit) = (Arc::downgrade(self), kit.clone());
        let (project, was) = (project.clone(), tool.clone());
        let is_signed_in = account.is_some();
        let used = Mutex::new(account.map(|account| account.header()));
        let ask = move |what| {
            let Some(core) = core.upgrade() else {
                return Renewal::Later("Aere is closing.".into());
            };
            let mut used = lock(&used);
            // (One that is only being typed isn't there, or somewhere else, with a sign-in of its own that is none of this one's.)
            let now = kit
                .tools()
                .map(|tools| tools.into_iter().find(|tool| tool.id == was.id));
            let now = match now {
                Ok(now) => now.filter(|tool| is_same(tool, &was)),
                Err(why) => return Renewal::Later(why.0),
            };
            let Some(now) = now else {
                return Renewal::Over;
            };
            // (One that is good but not enough isn't renewed: it would be the
            // same again.)
            let refused = used.as_deref().filter(|_| what == Ask::Renewed);
            match core.account(&kit, &project, &now, &url, refused) {
                Ok(Some(account)) if used.as_ref() == Some(&account.header()) => Renewal::Over,
                Ok(Some(account)) => {
                    *used = Some(account.header());
                    Renewal::Headers(with(&headers, &account))
                }
                Ok(None) | Err(Refused::SignedOut(_)) => Renewal::Over,
                Err(why) => Renewal::Later(why.to_string()),
            }
        };
        let renew = Renew {
            is_signed_in,
            ask: Box::new(ask),
        };
        Ok((launch, Some(renew)))
    }

    /// The person's sign-in to `tool` at `url`, renewed when it is about to
    /// run out, or when it is the one that was `refused` (as its header).
    /// Blocking.
    fn account(
        &self,
        kit: &Kit,
        project: &ProjectId,
        tool: &Tool,
        url: &url::Url,
        refused: Option<&str>,
    ) -> Result<Option<Account>, Refused> {
        let is_done = tool.sign_in.as_ref().is_some_and(|sign_in| sign_in.is_done);
        if !is_done || !may_sign_in(tool) {
            return Ok(None);
        }
        let one = lock(&self.servers.renewing)
            .entry(tool.id)
            .or_default()
            .clone();
        let begun = Instant::now();
        let mut last = lock(&one);
        let failed = |why: Refusal| Refused::Failed(why.0);
        let Some(kept) = kit.sign_in_of(tool.id).map_err(failed)? else {
            return Ok(None);
        };
        let over = || {
            if let Err(why) = kit.drop_sign_in(tool.id, Some(&kept)) {
                tracing::warn!(%why, "a sign-in that is over stays");
            }
            self.tools_changed(project);
        };
        // Never to another address than the one the person signed in to.
        let account = Account::parse(&kept).filter(|account| account.address == url.as_str());
        let Some(account) = account else {
            over();
            return Ok(None);
        };
        let is_refused = refused.is_some_and(|refused| refused == account.header());
        if !is_refused && !account.is_old() {
            return Ok(Some(account));
        }
        let known = last.take();
        let known = known.filter(|last| last.at > begun && last.of == account.header());
        let renewed = match &known {
            Some(last) => Err(last.why.clone()),
            None => sign_in::renewed(&account),
        };
        if let Err(why) = &renewed {
            *last = Some(NotRenewed {
                of: account.header(),
                at: known.map_or_else(Instant::now, |last| last.at),
                why: why.clone(),
            });
        }
        match renewed {
            Ok(fresh) => {
                match kit.renew_sign_in(tool.id, &kept, &fresh.to_text()) {
                    Ok(true) => {}
                    // Signed out meanwhile.
                    Ok(false) => {
                        sign_in::end(&fresh);
                        return Ok(None);
                    }
                    Err(why) => tracing::warn!(%why, "a renewed sign-in can't be kept"),
                }
                if tool
                    .sign_in
                    .as_ref()
                    .is_some_and(|sign_in| sign_in.is_wanted)
                {
                    self.tools_changed(project);
                }
                Ok(Some(fresh))
            }
            Err(why @ Refused::SignedOut(_)) => {
                over();
                Err(why)
            }
            // It is good for a little while yet.
            Err(_) if !is_refused && !account.is_over() => Ok(Some(account)),
            Err(why) => Err(why),
        }
    }

    /// Tells a service that a sign-in is over. Nobody waits for that.
    pub(crate) fn end_sign_in(&self, kept: &str) {
        let Some(account) = Account::parse(kept) else {
            return;
        };
        let end = move || sign_in::end(&account);
        let thread = std::thread::Builder::new().name("sign-out".into());
        if let Err(err) = thread.spawn(end) {
            tracing::warn!(%err, "a service isn't told that a sign-in is over");
        }
    }

    pub(crate) fn stop_sign_in(&self, id: Uuid) {
        if let Some(one) = lock(&self.servers.sign_ins).remove(&id) {
            one.stop.stop();
        }
    }

    pub(crate) fn stop_tool_sign_in(&self, project: &ProjectId, id: &str) -> CoreResult<Response> {
        self.stop_sign_in(id_of(id)?);
        self.tools_changed(project);
        Ok(Response::Ok)
    }

    /// Finds the service's page, for the person to open.
    pub(crate) async fn start_tool_sign_in(
        self: &Arc<Self>,
        project: &ProjectId,
        id: &str,
    ) -> CoreResult<Response> {
        self.check_not_archived(&self.project(project)?)?;
        let (id, kit) = (id_of(id)?, self.kit_of(project)?);
        let stop = Arc::new(Stop::default());
        let (says, done) = watch::channel(None);
        let one = SignIn {
            stop: stop.clone(),
            done,
            at: None,
            is_in: false,
        };
        // (The later counts.)
        if let Some(before) = lock(&self.servers.sign_ins).insert(id, one) {
            before.stop.stop();
        }
        let mut begins = Begins {
            core: self.clone(),
            project: project.clone(),
            id,
            stop: Some(stop.clone()),
        };
        self.tools_changed(project);
        let begin = {
            let (kit, stop) = (kit.clone(), stop.clone());
            move || {
                let failed = |why: Refusal| Refused::Failed(why.0);
                let tool = kit.tool(id).map_err(failed)?;
                let keys = kit.keys_of(id).map_err(failed)?;
                let launch = tool.launch(&keys, None, None).map_err(failed)?;
                let Launch::Web { url, .. } = launch else {
                    return Err(Refused::Failed("It runs here: there is no page.".into()));
                };
                let said = tool.sign_in.clone().unwrap_or_default().said;
                let before = kit.sign_in_of(id).map_err(failed)?;
                let before = before.and_then(|kept| Account::parse(&kept));
                let keep = before.as_ref().and_then(|account| account.scope.as_deref());
                let waiting = sign_in::begin(&url, &said, keep, &stop);
                if let Err(why @ (Refused::NoPage(_) | Refused::OnlyKnownApps(_))) = &waiting {
                    kit.note_no_sign_in(id, &why.to_string()).map_err(failed)?;
                }
                Ok((tool, waiting?))
            }
        };
        let begun = aside(begin).await?;
        let (tool, waiting) = begun.map_err(|why| sign_in_refused(&why))?;
        let page = waiting.page.to_string();
        match lock(&self.servers.sign_ins).get_mut(&id) {
            Some(one) if Arc::ptr_eq(&one.stop, &stop) => one.at = Some(waiting.host()),
            // Another one came meanwhile, or the person stopped it.
            _ => return Err(sign_in_refused(&Refused::Cancelled)),
        }
        let (core, project) = (Arc::downgrade(self), project.clone());
        let wait = move || {
            let made = waiting.finish(sign_in::PAGE_TIME, &stop);
            let Some(core) = core.upgrade() else { return };
            let done = core.sign_in_made(&kit, &project, &tool, made, &stop);
            says.send_replace(Some(done));
            core.tools_changed(&project);
        };
        (std::thread::Builder::new().name("sign-in".into()))
            .spawn(wait)
            .map_err(internal)?;
        begins.stop = None;
        self.tools_changed(&begins.project);
        Ok(Response::ToolSignInPage { url: page })
    }

    /// The person is done on the page: keeps it, and tries the tool with it.
    fn sign_in_made(
        self: &Arc<Self>,
        kit: &Kit,
        project: &ProjectId,
        tool: &Tool,
        made: Result<Account, Refused>,
        stop: &Arc<Stop>,
    ) -> Done {
        let made = made.map_err(|why| sign_in_refused(&why))?;
        let before = kit.sign_in_of(tool.id).ok().flatten();
        let is_kept = match stop.is_stopped() {
            true => Err(sign_in_refused(&Refused::Cancelled)),
            false => match kit.keep_sign_in(tool, &made.to_text()) {
                Ok(true) => Ok(()),
                Ok(false) => Err(refused(
                    "The tool changed while you were signing in. Try again.",
                )),
                Err(why) => Err(refused(why.0)),
            },
        };
        if let Err(why) = is_kept {
            sign_in::end(&made);
            return Err(why);
        }
        if let Some(before) = before {
            self.end_sign_in(&before);
        }
        if let Some(one) = lock(&self.servers.sign_ins).get_mut(&tool.id)
            && Arc::ptr_eq(&one.stop, stop)
        {
            one.is_in = true;
        }
        self.tools_changed(project);
        let now = kit.tool(tool.id).map_err(|why| refused(why.0))?;
        let checked = self.try_saved(kit, project, &now, stop);
        match stop.is_stopped() {
            true => Err(sign_in_refused(&Refused::Cancelled)),
            false => Ok(shown_found(checked)),
        }
    }

    pub(crate) async fn finish_tool_sign_in(&self, id: &str) -> CoreResult<Response> {
        let id = id_of(id)?;
        let done = lock(&self.servers.sign_ins)
            .get(&id)
            .map(|one| one.done.clone());
        let cancelled = || sign_in_refused(&Refused::Cancelled);
        let mut done = done.ok_or_else(cancelled)?;
        let done = done.wait_for(Option::is_some).await;
        let done = done.map_err(|_| cancelled())?.clone();
        let found = done.unwrap_or_else(|| Err(cancelled()))?;
        Ok(Response::ToolFound { found })
    }

    // -- trying one ---------------------------------------------------------

    /// Starts it as an agent would. Blocking, for a while.
    pub(crate) fn try_tool(
        self: &Arc<Self>,
        kit: &Kit,
        project: &ProjectId,
        tool: &Tool,
        keys: &Keys,
        stop: &Stop,
    ) -> Checked {
        let env = self.tool_env();
        let (launch, _files) = match self.launch(kit, project, tool, keys, &env) {
            Ok(ready) => ready,
            Err(why) => return Checked::problem(why.0),
        };
        match self.signed_in(kit, project, tool, launch) {
            Ok((launch, renew)) => check::check(&tool.name, launch, &env, renew, check::TIME, stop),
            Err(why) => refused_as(&why),
        }
    }

    fn try_saved(
        self: &Arc<Self>,
        kit: &Kit,
        project: &ProjectId,
        tool: &Tool,
        stop: &Stop,
    ) -> Checked {
        let checked = match kit.keys_of(tool.id) {
            Ok(keys) => self.try_tool(kit, project, tool, &keys, stop),
            Err(why) => Checked::problem(why.0),
        };
        if !stop.is_stopped() {
            self.note(kit, project, tool, &found_in(&checked));
        }
        checked
    }

    /// Runs `work` as the one check of the tool `id`.
    pub(crate) async fn checking<T: Send + 'static>(
        &self,
        project: &ProjectId,
        id: Uuid,
        work: impl FnOnce(&Stop) -> T + Send + 'static,
    ) -> CoreResult<T> {
        let stop = Arc::new(Stop::default());
        let of = (project.clone(), id);
        if let Some(before) = lock(&self.servers.checks).insert(of.clone(), stop.clone()) {
            before.stop();
        }
        let _stops = StopWith(stop.clone());
        let done = {
            let stop = stop.clone();
            aside(move || work(&stop)).await
        };
        let is_stopped = stop.is_stopped();
        let mut checks = lock(&self.servers.checks);
        if (checks.get(&of)).is_some_and(|running| Arc::ptr_eq(running, &stop)) {
            checks.remove(&of);
        }
        match is_stopped {
            true => Err(stopped("The check was stopped.")),
            false => done,
        }
    }

    pub(crate) async fn check_tool_draft(
        self: &Arc<Self>,
        project: &ProjectId,
        draft: ToolDraft,
    ) -> CoreResult<Response> {
        self.check_not_archived(&self.project(project)?)?;
        let (kit, draft) = (self.kit_of(project)?, draft_of(draft)?);
        self.env_async().await;
        let (core, of, id) = (self.clone(), project.clone(), draft.id);
        let work = move |stop: &Stop| {
            let (tool, keys) = kit.drafted(draft.clone())?;
            let checked = core.try_tool(&kit, &of, &tool, &keys, stop);
            if !stop.is_stopped() {
                *lock(&core.servers.tried) = Some((of, draft, found_in(&checked)));
            }
            Ok(checked)
        };
        let checked = self.checking(project, id, work).await?;
        Ok(Response::ToolFound {
            found: shown_found(checked.map_err(|why: Refusal| refused(why.0))?),
        })
    }

    pub(crate) async fn check_project_tool(
        self: &Arc<Self>,
        project: &ProjectId,
        id: &str,
    ) -> CoreResult<Response> {
        self.check_not_archived(&self.project(project)?)?;
        let (kit, id) = (self.kit_of(project)?, id_of(id)?);
        self.env_async().await;
        let (core, of) = (self.clone(), project.clone());
        let work = move |stop: &Stop| {
            let tool = kit.tool(id)?;
            Ok(core.try_saved(&kit, &of, &tool, stop))
        };
        let checked = self.checking(project, id, work).await?;
        Ok(Response::ToolFound {
            found: shown_found(checked.map_err(|why: Refusal| refused(why.0))?),
        })
    }

    pub(crate) fn stop_tool_check(&self, project: &ProjectId, id: &str) -> CoreResult<Response> {
        self.stop_check(project, id_of(id)?);
        Ok(Response::Ok)
    }

    pub(crate) fn stop_check(&self, project: &ProjectId, id: Uuid) {
        if let Some(running) = lock(&self.servers.checks).get(&(project.clone(), id)) {
            running.stop();
        }
    }

    // -- changing them ------------------------------------------------------

    /// What came of trying just this draft, if that was the last one tried.
    fn tried(&self, project: &ProjectId, draft: &Draft) -> Option<Found> {
        let (of, tried, found) = lock(&self.servers.tried).take()?;
        // (What it is called changes nothing.)
        let is_same =
            (&tried.id, &tried.target, &tried.keys) == (&draft.id, &draft.target, &draft.keys);
        (of == *project && is_same).then_some(found)
    }

    /// Adds the tool or changes it.
    pub(crate) async fn save_tool(&self, project: &ProjectId, draft: ToolDraft) -> CoreResult<()> {
        let draft = draft_of(draft)?;
        let found = self.tried(project, &draft);
        let save = move |kit: &Kit| kit.save_tool(draft, found.as_ref());
        if let Some(gone) = self.with_kit(project, save).await? {
            self.end_sign_in(&gone);
        }
        Ok(())
    }

    /// Takes it out. It can be put back for a while; then its keys are gone,
    /// and its service is told.
    pub(crate) async fn remove_tool(
        self: &Arc<Self>,
        project: &ProjectId,
        id: &str,
    ) -> CoreResult<()> {
        let (kit, id) = (self.kit_of(project)?, id_of(id)?);
        self.stop_sign_in(id);
        let taken = self.with_kit(project, move |kit| kit.remove_tool(id));
        let Some(taken) = taken.await? else {
            return Ok(());
        };
        self.end_tools(project, [id]);
        if let Some(gone) = &taken.gone {
            self.end_sign_in(gone);
        }
        self.after_put_back(move |core| {
            if let Some(kept) = kit.let_go(taken.time) {
                core.end_sign_in(&kept);
            }
        });
        Ok(())
    }

    /// Nobody goes on with them: they are gone, or turned off.
    pub(crate) fn end_tools(&self, project: &ProjectId, ids: impl IntoIterator<Item = Uuid>) {
        for id in ids {
            self.stop_check(project, id);
            self.close_tool(id);
        }
    }

    /// Does `work` (blocking) once what was just taken out can't be put back
    /// any more.
    pub(crate) fn after_put_back(self: &Arc<Self>, work: impl FnOnce(&Arc<Self>) + Send + 'static) {
        let core = Arc::downgrade(self);
        let time = *self.servers.put_back.get().unwrap_or(&PUT_BACK);
        tokio::spawn(async move {
            tokio::time::sleep(time).await;
            if let Some(core) = core.upgrade() {
                _ = tokio::task::spawn_blocking(move || work(&core)).await;
            }
        });
    }

    pub(crate) async fn sign_out_of_tool(&self, project: &ProjectId, id: &str) -> CoreResult<()> {
        let id = id_of(id)?;
        // (A plugin is signed out of as one: its other tools go with it.)
        let all = move |kit: &Kit| {
            let part = kit.tool(id)?.plugin;
            let is_its = |tool: &aere_kit::Tool| {
                let of = tool.plugin.as_ref().map(|part| &part.id);
                tool.id == id || of.is_some() && of == part.as_ref().map(|part| &part.id)
            };
            let tools = kit.tools()?.into_iter().filter(is_its);
            Ok(tools.map(|tool| tool.id).collect::<Vec<_>>())
        };
        for id in self.with_kit(project, all).await? {
            self.stop_sign_in(id);
            let drop = move |kit: &Kit| kit.drop_sign_in(id, None);
            if let Some(gone) = self.with_kit(project, drop).await? {
                self.end_sign_in(&gone);
                self.close_tool(id);
            }
        }
        Ok(())
    }

    /// The project goes, and its tools with it.
    pub(crate) fn forget_tools(&self, project: &ProjectId, kit: &Kit) {
        let tools = kit.tools().unwrap_or_default();
        for tool in &tools {
            self.stop_sign_in(tool.id);
            self.close_tool(tool.id);
        }
        for ((of, _), stop) in lock(&self.servers.checks).iter() {
            if of == project {
                stop.stop();
            }
        }
        (kit.all_sign_ins().iter()).for_each(|kept| self.end_sign_in(kept));
    }
}

/// Where programs are.
fn path_in(env: &HashMap<String, String>) -> Option<&str> {
    let mut names = env.iter();
    let path = names.find(|(name, _)| name.eq_ignore_ascii_case("PATH"));
    path.map(|(_, path)| path.as_str())
}
