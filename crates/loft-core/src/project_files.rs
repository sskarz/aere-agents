// Changed for Aere Agents.
// Added for Aere Agents.
//! What a project's own files have an agent start or allow by itself, and
//! what the person said to that.
//!
//! A repository can bring tool servers, hooks and permissions for the agents
//! that work in it, and an agent started by us takes them without a word. So
//! the person is asked first, in the thread, the way it is done for a
//! worktree's setup command. A yes holds for this agent in this project for
//! as long as nothing of it changes.

use crate::git_filters::Filter;
use crate::{Core, agent_env, harness_config, lock};
use loft_harness::{Brought, Harness, ProjectFiles};
use loft_protocol::{
    DecisionKind, HarnessId, PermissionMode, RequestId, RequestKind, RequestStatus, RuntimeRequest,
    Thread, ThreadId, ThreadStatus, ThreadWorkspace, TurnId,
};
use sha2::{Digest as _, Sha256};
use std::path::{Path, PathBuf};

/// What stands for `brought` in the approvals: other files, other words or
/// another order give another one. `None` when it can't be told whether it
/// stays the same.
fn print_of(brought: &[Brought]) -> Option<String> {
    let mut hash = Sha256::new();
    for b in brought {
        for part in [&b.file, &b.name, b.whole.as_ref()?] {
            hash.update((part.len() as u64).to_le_bytes());
            hash.update(part.as_bytes());
        }
    }
    Some(format!("{:x}", hash.finalize()))
}

/// All that an agent would start or allow by itself where it is about to
/// work.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Brings {
    /// By the project's own files.
    pub own: Vec<Brought>,
    /// By what the person gave the project: one list for each folder and
    /// each skill, so that a yes to one stays when another comes.
    pub given: Vec<Vec<Brought>>,
    /// By git's settings there: no agent starts these, git does.
    pub filters: Vec<Filter>,
}

impl Brings {
    pub fn is_empty(&self) -> bool {
        self.own.is_empty() && self.given.is_empty() && self.filters.is_empty()
    }

    fn lists(&self) -> impl Iterator<Item = &[Brought]> {
        let filters = self.filters.iter().map(|filter| &filter.brought[..]);
        self.for_the_agent().chain(filters)
    }

    fn for_the_agent(&self) -> impl Iterator<Item = &[Brought]> {
        let own = (!self.own.is_empty()).then_some(&self.own);
        own.into_iter().chain(&self.given).map(Vec::as_slice)
    }

    pub fn all(&self) -> impl Iterator<Item = &Brought> {
        self.lists().flatten()
    }

    /// Whether the agent can start without. (A folder or a skill the person
    /// gave can always stay away, and git goes without a filter.)
    pub fn can_be_left_out(&self, harness: &dyn Harness, workspace: &ThreadWorkspace) -> bool {
        self.own.is_empty() || Core::leaves_out(harness, &self.own, workspace)
    }
}

/// What the person said in one chat, to each list by itself.
#[derive(Debug, Clone, Default)]
pub(crate) struct Answers {
    harness: Option<HarnessId>,
    said: Vec<(Vec<Brought>, bool)>,
    /// To git's filters, whichever agent it is.
    filters: Vec<(Vec<Brought>, bool)>,
}

impl Answers {
    pub fn add(&mut self, harness: &HarnessId, brings: &Brings, is_yes: bool) {
        if self.harness.as_ref() != Some(harness) {
            self.said.clear();
            self.harness = Some(harness.clone());
        }
        let filters = brings.filters.iter().map(|filter| &filter.brought[..]);
        keep(&mut self.said, brings.for_the_agent(), is_yes);
        keep(&mut self.filters, filters, is_yes);
    }

    /// Whether the person was asked about it here already.
    pub fn has(&self, filter: &Filter) -> bool {
        (self.filters.iter()).any(|(said, _)| said[..] == filter.brought[..])
    }

    pub fn to(&self, harness: &HarnessId, brought: &[Brought]) -> Option<bool> {
        let mut said = self.said.iter();
        let said = said.find(|(list, _)| list == brought)?;
        (self.harness.as_ref() == Some(harness)).then_some(said.1)
    }

    /// Those to what may change without a trace were for one start.
    pub fn used(&mut self) {
        self.said.retain(|(list, _)| print_of(list).is_some());
    }
}

fn keep<'a>(
    said: &mut Vec<(Vec<Brought>, bool)>,
    lists: impl Iterator<Item = &'a [Brought]>,
    is_yes: bool,
) {
    for list in lists {
        said.retain(|(said, _)| said != list);
        said.push((list.to_vec(), is_yes));
    }
}

/// Where the answers are kept: by what the thread works on
/// ([`Core::works_on`]), apart from the project's commands.
fn key(works_on: &str, harness: &HarnessId) -> String {
    format!("{harness}/{works_on}")
}

impl Core {
    /// Whether the agent may start or allow it, as far as that was asked:
    /// first of all in this chat, where a no holds whatever is said in
    /// others.
    pub(crate) fn files_answer(
        &self,
        works_on: &str,
        harness: &HarnessId,
        here: &Answers,
        brought: &[Brought],
    ) -> Option<bool> {
        let approved = || self.files_approved(works_on, harness, brought);
        here.to(harness, brought)
            .or_else(|| approved().then_some(true))
    }
}

impl Core {
    pub(crate) fn files_approved(
        &self,
        works_on: &str,
        harness: &HarnessId,
        brought: &[Brought],
    ) -> bool {
        print_of(brought).is_some_and(|print| self.is_allowed(&key(works_on, harness), &print))
    }

    /// Remember the yes to all that is for the agent.
    pub(crate) fn approve_all(&self, works_on: &str, harness: &HarnessId, brings: &Brings) {
        for brought in brings.for_the_agent() {
            self.approve_files(works_on, harness, brought);
        }
    }

    /// Remember the yes to `brought`, with the project's allowed commands.
    pub(crate) fn approve_files(&self, works_on: &str, harness: &HarnessId, brought: &[Brought]) {
        let Some(print) = print_of(brought) else {
            return;
        };
        if let Err(err) = self.allow(&key(works_on, harness), vec![print]) {
            tracing::warn!(err = %err.message, "couldn't keep the approval of a project's files");
        }
        // The agent's commands there may be more now.
        lock(&self.commands).retain(|(agent, _, _), _| agent != harness.as_str());
    }

    /// What the project's files bring for an agent that starts in `cwd`, or
    /// comes upon in what lies in `workspace`. Blocking.
    pub(crate) fn project_files(
        &self,
        harness: &dyn Harness,
        cwd: &Path,
        workspace: &ThreadWorkspace,
    ) -> Vec<Brought> {
        let hcfg = harness_config(&self.config(), &harness.id());
        let env = agent_env(&self.env(), &hcfg);
        let mut brought = harness.project_files(cwd, &env);
        let ThreadWorkspace::Workbench { path, parts } = workspace else {
            return brought;
        };
        for part in parts {
            // By where a link leads: that is what the agent would read.
            let at = match &part.copy {
                Some(_) => Path::new(path).join(&part.name),
                None => PathBuf::from(&part.folder),
            };
            for mut one in harness.project_files(&at, &env) {
                let is_in = is_in_it(&one);
                one.file = format!("{}/{}", part.name, one.file);
                // (Some look through all that lies where the agent starts.)
                if is_in && !brought.contains(&one) {
                    brought.push(one);
                }
            }
        }
        brought
    }

    /// Whether the agent can start without `brought`. What lies in a
    /// workbench's folders no agent can be told to pass over.
    pub(crate) fn leaves_out(
        harness: &dyn Harness,
        brought: &[Brought],
        workspace: &ThreadWorkspace,
    ) -> bool {
        let is_in_a_part = |b: &Brought| match workspace {
            ThreadWorkspace::Workbench { parts, .. } => (b.file.split_once('/'))
                .is_some_and(|(first, _)| parts.iter().any(|part| part.name == first)),
            _ => false,
        };
        harness.leaves_out(brought) && !brought.iter().any(is_in_a_part)
    }

    /// What a program that only asks the agent something in `cwd` is to do
    /// with the project's files. Nobody is asked for that: what isn't
    /// allowed is left out. `None` when the agent can't do that. Only what
    /// was allowed under `works_on` ([`Core::works_on`]) counts, not what
    /// another project in the same folder may do. Blocking.
    pub(crate) fn project_files_unasked(
        &self,
        harness: &dyn Harness,
        cwd: &Path,
        works_on: Option<&str>,
    ) -> Option<ProjectFiles> {
        let mut here = self.with_store(|s| s.threads()).unwrap_or_default();
        here.retain(|t| Path::new(&t.cwd) == cwd);
        // (What is in the folder doesn't depend on who asks.)
        let bench = here
            .iter()
            .map(|t| &t.workspace)
            .find(|w| matches!(w, ThreadWorkspace::Workbench { .. }));
        let workspace = bench.unwrap_or(&ThreadWorkspace::Local);
        let brought = self.project_files(harness, cwd, workspace);
        if brought.is_empty() {
            return Some(ProjectFiles::BringNothing);
        }
        if let Some(works_on) = works_on {
            let id = harness.id();
            // An agent with full access works here: it could run all of it.
            let full = |t: &Thread| {
                t.status != ThreadStatus::Archived
                    && t.harness == id
                    && t.permission_mode == Some(PermissionMode::FullAccess)
                    && self.works_on(t) == works_on
            };
            if here.iter().any(full) || self.files_approved(works_on, &id, &brought) {
                return Some(ProjectFiles::Allowed);
            }
        }
        Self::leaves_out(harness, &brought, workspace).then_some(ProjectFiles::LeftOut)
    }
}

/// Whether it lies in the folder of a workbench that was looked at. What is above that, or in the repository it is a copy of, is found from
/// where the agent starts, or by nobody.
pub(crate) fn is_in_it(one: &Brought) -> bool {
    !one.file.starts_with("../") && !Path::new(&one.file).is_absolute()
}

/// The card that asks about it.
pub(crate) fn request(
    thread: &ThreadId,
    turn: Option<TurnId>,
    harness: &dyn Harness,
    brings: &Brings,
    workspace: &ThreadWorkspace,
) -> RuntimeRequest {
    let agent = crate::forks::harness_display(&harness.id());
    let mut files: Vec<&str> = brings.all().map(|b| b.file.as_str()).collect();
    files.dedup();
    let more = files.len().saturating_sub(3);
    files.truncate(3);
    let more = if more > 0 {
        format!(" and {more} more")
    } else {
        String::new()
    };
    let shown: Vec<serde_json::Value> = brings
        .all()
        .map(|b| {
            let name = if b.name.is_empty() {
                b.file.clone()
            } else {
                format!("{} · {}", b.file, b.name)
            };
            // Last, whether that is all there is to see of it.
            serde_json::json!([name, b.what, !b.is_cut])
        })
        .collect();
    let without = brings.can_be_left_out(harness, workspace);
    let mut options = vec![DecisionKind::AllowOnce];
    if without {
        options.push(DecisionKind::Deny);
    }
    options.push(DecisionKind::DenyAndStop);
    let only_git = brings.own.is_empty() && brings.given.is_empty();
    let mut git = brings.filters.iter().map(|its| its.driver.filter.is_some());
    let (has_filters, connects) = (git.clone().any(|is| is), git.any(|is| !is));
    let denied = if only_git {
        let mut goes = Vec::new();
        if has_filters {
            goes.push("files with such a filter are left out of Changes and Undo");
        }
        if connects {
            goes.push("a copy may start from an older version");
        }
        format!("Denied, {}.", goes.join(", and "))
    } else if brings.own.is_empty() {
        format!("Denied, {agent} starts without those folders and skills.")
    } else if without {
        format!(
            "Denied, {agent} starts without this project's settings, and may not see its \
             instructions."
        )
    } else {
        format!("{agent} can't start without them.")
    };
    let holds = if only_git {
        "for this repository without asking until they change"
    } else if brings.all().all(|b| b.whole.is_some()) {
        // (A yes is kept for those: `Core::works_on`.)
        match workspace {
            ThreadWorkspace::Workbench { .. } | ThreadWorkspace::NewWorkbench { .. } => {
                "in this project and these folders without asking until they change"
            }
            _ => "in this project and folder without asking until they change",
        }
    } else {
        "this time: not all of it could be looked at, so you are asked again"
    };
    let (what, starts) = if only_git {
        (
            "Git settings".to_owned(),
            match (has_filters, connects) {
                (true, false) => "Git starts these by itself for files it reads or writes.",
                (false, _) => "Git signs in and connects with these to get the newest version.",
                (true, true) => {
                    "Git starts these by itself, for files it reads or writes and to get the \
                     newest version."
                }
            }
            .to_owned(),
        )
    } else {
        let and_git = if brings.filters.is_empty() {
            ""
        } else {
            ", or git does"
        };
        (
            format!("Project settings for {agent}"),
            format!("{agent} starts or allows these by itself{and_git}."),
        )
    };
    RuntimeRequest {
        id: RequestId::new(),
        thread_id: thread.clone(),
        turn_id: turn,
        item_id: None,
        kind: RequestKind::ToolApproval,
        title: format!("{what}: {}{more}", files.join(", ")),
        detail: serde_json::json!({
            "project_files": shown,
            "decision_reason": format!(
                "{starts} Allowed, it does so {holds}. {denied}"
            ),
        }),
        options,
        status: RequestStatus::Open,
        decision: None,
        opened_at_ms: loft_store::now_ms(),
        reply: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::CoreOptions;
    use crate::tests::{git, new_thread, thread_snapshot, wait_for};
    use loft_harness::brought::Finder;
    use loft_harness::fake::FakeHarness;
    use loft_harness::{Capabilities, SessionConfig, SessionHandle};
    use loft_protocol::{
        ErrorCode, ItemBody, Request, Response, SlashCommandInfo, Thread, TurnStatus,
    };
    use loft_store::Store;
    use std::collections::HashMap;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    /// An agent that takes servers from a project's `agent.json`, and what
    /// its sessions were to do with them.
    #[derive(Default, Clone)]
    struct Agent {
        /// The second of two.
        other: bool,
        needs_them: bool,
        /// The one thread that everything else here waits for.
        busy: Option<std::thread::ThreadId>,
        fails: Arc<AtomicBool>,
        started: Arc<Mutex<Vec<ProjectFiles>>>,
    }

    impl Harness for Agent {
        fn id(&self) -> HarnessId {
            if self.other {
                return HarnessId::claude();
            }
            FakeHarness.id()
        }

        fn capabilities(&self) -> Capabilities {
            FakeHarness.capabilities()
        }

        fn project_files(&self, cwd: &Path, env: &HashMap<String, String>) -> Vec<Brought> {
            assert!(env.contains_key("OURS"), "not the agent's environment");
            assert_ne!(self.busy, Some(std::thread::current().id()));
            let mut finder = Finder::new(cwd);
            finder.settings(&cwd.join("agent.json"), &["model"], &["servers"]);
            finder.found()
        }

        fn leaves_out(&self, _: &[Brought]) -> bool {
            !self.needs_them
        }

        fn list_commands(
            &self,
            _: &HashMap<String, String>,
            _: Option<PathBuf>,
            _: &str,
            files: ProjectFiles,
        ) -> anyhow::Result<Vec<SlashCommandInfo>> {
            Ok(vec![SlashCommandInfo {
                name: format!("{files:?}"),
                ..Default::default()
            }])
        }

        fn open_session(&self, cfg: SessionConfig) -> anyhow::Result<SessionHandle> {
            self.started.lock().unwrap().push(cfg.project_files);
            anyhow::ensure!(!self.fails.load(Ordering::SeqCst), "no agent today");
            FakeHarness.open_session(cfg)
        }
    }

    struct Bench {
        _temp: tempfile::TempDir,
        dir: PathBuf,
        agent: Agent,
        core: Arc<Core>,
    }

    impl Bench {
        fn new(needs_them: bool) -> Self {
            let temp = tempfile::tempdir().unwrap();
            // Projects are known by their real folder.
            let dir = loft_config::canonicalize(temp.path()).unwrap();
            let agent = Agent {
                needs_them,
                busy: Some(std::thread::current().id()),
                ..Default::default()
            };
            let core = Self::core(&dir, &agent);
            Self {
                _temp: temp,
                dir,
                agent,
                core,
            }
        }

        fn core(dir: &Path, agent: &Agent) -> Arc<Core> {
            let paths = loft_config::Paths::new(dir.join("home"));
            std::fs::create_dir_all(paths.private_dir()).unwrap();
            Core::new(
                Store::open(&dir.join("db.sqlite")).unwrap(),
                vec![
                    Arc::new(agent.clone()),
                    Arc::new(Agent {
                        other: true,
                        ..agent.clone()
                    }),
                ],
                CoreOptions {
                    env: Arc::new(HashMap::from([
                        ("PATH".into(), std::env::var("PATH").unwrap()),
                        ("OURS".into(), "1".into()),
                    ])),
                    paths: Some(paths),
                    flush_interval: Duration::from_millis(20),
                    worktrees_dir: dir.join("worktrees"),
                    ..Default::default()
                },
            )
        }

        /// A project's folder whose file has `server` run.
        fn project(&self, name: &str, server: &str) -> PathBuf {
            let dir = self.dir.join(name);
            std::fs::create_dir_all(&dir).unwrap();
            let file = serde_json::json!({ "servers": { "db": { "command": server } } });
            std::fs::write(dir.join("agent.json"), file.to_string()).unwrap();
            dir
        }

        async fn send(&self, thread: &Thread) {
            self.core
                .handle(Request::SendMessage {
                    thread_id: thread.id.clone(),
                    text: "go".into(),
                    attachments: vec![],
                })
                .await
                .unwrap();
        }

        async fn mode(&self, thread: &Thread, mode: impl Into<Option<PermissionMode>>) {
            let set = Request::SetPermissionMode {
                thread_id: thread.id.clone(),
                mode: mode.into(),
                id: None,
                agent: None,
            };
            self.core.handle(set).await.unwrap();
        }

        async fn info(&self, thread: &Thread) -> Result<Response, ErrorCode> {
            let info = Request::AgentInfo {
                thread_id: thread.id.clone(),
                kind: loft_protocol::AgentInfoKind::Context,
            };
            self.core.handle(info).await.map_err(|err| err.code)
        }

        async fn start(&self, project: &Path) -> Thread {
            let thread = new_thread(&self.core, project).await;
            self.send(&thread).await;
            thread
        }

        /// The question of `thread`, once it asks.
        async fn asked(&self, thread: &Thread) -> RuntimeRequest {
            let waits = |t: &Thread, _: &[_]| t.status == ThreadStatus::WaitingApproval;
            wait_for(&self.core, &thread.id, waits).await;
            let (_, _, _, requests) = thread_snapshot(&self.core, &thread.id);
            let open = |r: &RuntimeRequest| r.status == RequestStatus::Open;
            requests.into_iter().find(open).unwrap()
        }

        async fn answer(&self, thread: &Thread, decision: DecisionKind) -> RuntimeRequest {
            let request = self.asked(thread).await;
            self.core
                .handle(Request::RespondRequest {
                    thread_id: thread.id.clone(),
                    request_id: request.id.clone(),
                    decision,
                    reply: None,
                })
                .await
                .unwrap();
            request
        }

        /// How the latest turn of `thread` ended, and how often it asked.
        async fn ended(&self, thread: &Thread) -> (TurnStatus, usize) {
            let over = |t: &Thread, turns: &[loft_protocol::Turn]| {
                matches!(t.status, ThreadStatus::Idle | ThreadStatus::Error)
                    && turns.iter().all(|t| t.status.is_terminal())
            };
            wait_for(&self.core, &thread.id, over).await;
            let (_, turns, _, requests) = thread_snapshot(&self.core, &thread.id);
            (turns.last().unwrap().status, requests.len())
        }

        fn started(&self) -> Vec<ProjectFiles> {
            std::mem::take(&mut self.agent.started.lock().unwrap())
        }

        async fn commands(&self, cwd: &Path) -> String {
            self.commands_of(self.agent.id(), cwd).await
        }

        /// Has the agent start again with the next message.
        async fn effort(&self, thread: &Thread, effort: &str) {
            let effort = Request::SetEffort {
                thread_id: thread.id.clone(),
                effort: Some(effort.into()),
                agent: None,
            };
            self.core.handle(effort).await.unwrap();
        }

        /// As the latest thread there asks for them.
        async fn commands_of(&self, harness: HarnessId, cwd: &Path) -> String {
            let threads = self.core.with_store(|s| s.threads()).unwrap();
            let there = threads.into_iter().filter(|t| Path::new(&t.cwd) == cwd);
            let thread = there.max_by_key(|t| t.created_at_ms).map(|t| t.id);
            self.commands_for(harness, cwd, thread).await
        }

        async fn commands_for(
            &self,
            harness: HarnessId,
            cwd: &Path,
            thread_id: Option<ThreadId>,
        ) -> String {
            let request = Request::ListCommands {
                harness,
                cwd: cwd.to_string_lossy().into_owned(),
                thread_id,
            };
            match self.core.handle(request).await.unwrap() {
                Response::Commands { commands } => commands.into_iter().map(|c| c.name).collect(),
                other => panic!("{other:?}"),
            }
        }
    }

    #[tokio::test]
    async fn an_agent_starts_only_once_the_person_answered_for_the_projects_files() {
        let mut bench = Bench::new(false);
        let project = bench.project("project", "serve one");
        let done = TurnStatus::Completed;

        // Denied: it starts without them, and goes on that way.
        let first = bench.start(&project).await;
        let asked = bench.asked(&first).await;
        assert!(bench.started().is_empty(), "started before the answer");
        assert_eq!(asked.title, "Project settings for Fake: agent.json");
        assert_eq!(
            asked.detail["project_files"],
            serde_json::json!([["agent.json · db", "serve one", true]])
        );
        bench.answer(&first, DecisionKind::Deny).await;
        assert_eq!(bench.ended(&first).await, (done, 1));
        assert_eq!(bench.started(), [ProjectFiles::LeftOut]);
        assert_eq!(bench.commands(&project).await, "LeftOut");

        // Allowed: it starts with them, from then on unasked.
        let second = bench.start(&project).await;
        bench.answer(&second, DecisionKind::AllowOnce).await;
        assert_eq!(bench.ended(&second).await, (done, 1));
        let third = bench.start(&project).await;
        assert_eq!(bench.ended(&third).await, (done, 0));
        assert_eq!(bench.started(), [ProjectFiles::Allowed; 2]);
        assert_eq!(bench.commands(&project).await, "Allowed");

        // Also after a restart, but not in another project.
        bench.core = Bench::core(&bench.dir, &bench.agent);
        let fourth = bench.start(&project).await;
        assert_eq!(bench.ended(&fourth).await, (done, 0));
        assert_eq!(bench.started(), [ProjectFiles::Allowed]);
        let other = bench.project("other", "serve one");
        let fifth = bench.start(&other).await;
        bench.answer(&fifth, DecisionKind::DenyAndStop).await;
        let stopped = TurnStatus::Interrupted;
        assert_eq!(bench.ended(&fifth).await, (stopped, 1));

        // What changed is asked about again, also while it is asked about.
        bench.project("project", "serve two");
        let sixth = bench.start(&project).await;
        bench.asked(&sixth).await;
        bench.project("project", "serve three");
        let two = bench.answer(&sixth, DecisionKind::AllowOnce).await;
        assert_eq!(two.detail["project_files"][0][1], "serve two");
        let three = bench.answer(&sixth, DecisionKind::DenyAndStop).await;
        assert_eq!(three.detail["project_files"][0][1], "serve three");
        assert_eq!(bench.ended(&sixth).await, (stopped, 2));
        assert!(bench.started().is_empty());
    }

    /// Two projects may have the same folder, and a chat outside them too.
    #[tokio::test]
    async fn a_yes_in_one_project_is_none_in_another_with_the_same_folder() {
        let bench = Bench::new(false);
        let folder = bench.project("project", "serve");
        let first = bench.start(&folder).await;
        bench.answer(&first, DecisionKind::AllowOnce).await;
        bench.ended(&first).await;
        let chat = Request::CreateChat {
            harness: bench.agent.id(),
            folder: Some(folder.to_string_lossy().into_owned()),
            own_copy: false,
        };
        let Response::Thread { thread: chat } = bench.core.handle(chat).await.unwrap() else {
            panic!("no chat");
        };
        assert_eq!(chat.cwd, first.cwd);
        let commands = |thread: Option<&Thread>| {
            bench.commands_for(bench.agent.id(), &folder, thread.map(|t| t.id.clone()))
        };
        for mode in [PermissionMode::AskAll, PermissionMode::FullAccess] {
            bench.mode(&first, mode).await;
            lock(&bench.core.commands).clear();
            assert_eq!(commands(Some(&first)).await, "Allowed");
            // (Asked right after: what is kept of the one isn't the other's.)
            assert_eq!(commands(Some(&chat)).await, "LeftOut", "{mode:?}");
            assert_eq!(commands(None).await, "LeftOut", "{mode:?}");
        }
        // A thread says nothing about a folder it doesn't work in.
        let other = bench.project("other", "serve");
        let elsewhere = bench.commands_for(bench.agent.id(), &other, Some(first.id.clone()));
        assert_eq!(elsewhere.await, "LeftOut");
    }

    #[tokio::test]
    async fn a_yes_on_another_machine_counts_in_that_chat_alone() {
        let bench = Bench::new(false);
        let project = bench.project("project", "serve");
        let done = TurnStatus::Completed;
        let first = bench.start(&project).await;
        let request = bench.asked(&first).await;
        let yes = Request::RespondRequest {
            thread_id: first.id.clone(),
            request_id: request.id,
            decision: DecisionKind::AllowOnce,
            reply: None,
        };
        bench.core.handle_device(yes, &bench.dir).await.unwrap();
        assert_eq!(bench.ended(&first).await, (done, 1));
        assert_eq!(bench.commands(&project).await, "LeftOut");
        // Its agent starts again without a question, another chat's doesn't.
        bench.effort(&first, "low").await;
        bench.send(&first).await;
        assert_eq!(bench.ended(&first).await, (done, 1));
        assert_eq!(bench.started(), [ProjectFiles::Allowed; 2]);
        let second = bench.start(&project).await;
        bench.answer(&second, DecisionKind::Deny).await;
        assert_eq!(bench.ended(&second).await, (done, 1));
        assert_eq!(bench.started(), [ProjectFiles::LeftOut]);
    }

    #[tokio::test]
    async fn an_archived_chats_full_access_counts_no_more() {
        let bench = Bench::new(false);
        let project = bench.project("project", "serve");
        let thread = new_thread(&bench.core, &project).await;
        bench.mode(&thread, PermissionMode::FullAccess).await;
        assert_eq!(bench.commands(&project).await, "Allowed");
        let thread_id = thread.id.clone();
        let force = true;
        let archive = Request::ArchiveThread { thread_id, force };
        bench.core.handle(archive).await.unwrap();
        assert_eq!(
            bench.commands_of(HarnessId::claude(), &project).await,
            "LeftOut"
        );
        lock(&bench.core.commands).clear();
        assert_eq!(bench.commands(&project).await, "LeftOut");
    }

    #[tokio::test]
    async fn an_agent_that_needs_the_projects_files_starts_with_them_or_not_at_all() {
        let bench = Bench::new(true);
        let project = bench.project("project", "serve");
        let thread = bench.start(&project).await;
        let asked = bench.answer(&thread, DecisionKind::Deny).await;
        assert_eq!(
            asked.options,
            [DecisionKind::AllowOnce, DecisionKind::DenyAndStop]
        );
        let stopped = TurnStatus::Interrupted;
        assert_eq!(bench.ended(&thread).await, (stopped, 1));
        // The next message asks again; stopping the turn takes that back.
        bench.send(&thread).await;
        bench.asked(&thread).await;
        let stop = Request::Interrupt {
            thread_id: thread.id.clone(),
        };
        bench.core.handle(stop).await.unwrap();
        assert_eq!(bench.ended(&thread).await, (stopped, 2));
        assert!(bench.started().is_empty());
        let (_, _, _, requests) = thread_snapshot(&bench.core, &thread.id);
        let no = Some(DecisionKind::DenyAndStop);
        assert_eq!(requests[1].decision, no);
        // An answer that comes later is none.
        let late = Request::RespondRequest {
            thread_id: thread.id.clone(),
            request_id: requests[1].id.clone(),
            decision: DecisionKind::AllowOnce,
            reply: None,
        };
        let late = bench.core.handle(late).await.unwrap_err();
        assert_eq!(late.code, ErrorCode::NotFound);
        assert_eq!(bench.commands(&project).await, "");
    }

    #[tokio::test]
    async fn nothing_is_asked_where_nothing_is_brought_or_all_is_allowed() {
        let bench = Bench::new(false);
        let done = TurnStatus::Completed;
        let plain = bench.dir.join("plain");
        std::fs::create_dir_all(&plain).unwrap();
        std::fs::write(plain.join("agent.json"), r#"{"model": "x"}"#).unwrap();
        let thread = bench.start(&plain).await;
        assert_eq!(bench.ended(&thread).await, (done, 0));

        let project = bench.project("project", "serve");
        let thread = new_thread(&bench.core, &project).await;
        // Without a message there is no turn to ask in.
        assert_eq!(bench.info(&thread).await.unwrap_err(), ErrorCode::Conflict);
        assert_eq!(bench.commands(&project).await, "LeftOut");
        bench.mode(&thread, PermissionMode::FullAccess).await;
        bench.send(&thread).await;
        assert_eq!(bench.ended(&thread).await, (done, 0));
        assert_eq!(
            bench.started(),
            [ProjectFiles::BringNothing, ProjectFiles::Allowed]
        );
    }

    #[tokio::test]
    async fn an_answer_holds_whatever_was_said_elsewhere_meanwhile() {
        let bench = Bench::new(false);
        let project = bench.project("project", "serve");
        let (done, no) = (TurnStatus::Completed, DecisionKind::Deny);
        let (denied, allowed) = (bench.start(&project).await, bench.start(&project).await);
        bench.asked(&denied).await;
        bench.answer(&allowed, DecisionKind::AllowOnce).await;
        assert_eq!(bench.ended(&allowed).await, (done, 1));
        assert_eq!(bench.started(), [ProjectFiles::Allowed]);
        // Nothing gets it started while it is asked.
        assert_eq!(bench.info(&denied).await.unwrap_err(), ErrorCode::Conflict);
        assert!(bench.started().is_empty());
        bench.answer(&denied, no).await;
        assert_eq!(bench.ended(&denied).await, (done, 1));
        assert_eq!(bench.started(), [ProjectFiles::LeftOut]);
        let (_, _, items, _) = thread_snapshot(&bench.core, &denied.id);
        let says = |i: &loft_protocol::Item| matches!(&i.body, ItemBody::Notice { text, .. } if text.starts_with("Started without"));
        assert_eq!(items.iter().filter(|i| says(i)).count(), 1);
    }

    #[tokio::test]
    async fn what_full_access_let_in_is_asked_about_once_it_ends() {
        let bench = Bench::new(false);
        let project = bench.project("project", "serve");
        let done = TurnStatus::Completed;
        let thread = new_thread(&bench.core, &project).await;
        bench.mode(&thread, PermissionMode::FullAccess).await;
        bench.send(&thread).await;
        assert_eq!(bench.ended(&thread).await, (done, 0));
        assert_eq!(bench.commands(&project).await, "Allowed");
        let other = bench.commands_of(HarnessId::claude(), &project).await;
        assert_eq!(other, "LeftOut", "it has no full access here");
        assert_eq!(bench.started(), [ProjectFiles::Allowed]);
        // Every other mode asks.
        for mode in [
            PermissionMode::Auto,
            PermissionMode::AcceptEdits,
            PermissionMode::ReadOnly,
            PermissionMode::AskAll,
        ] {
            bench.mode(&thread, mode).await;
            bench.send(&thread).await;
            bench.answer(&thread, DecisionKind::DenyAndStop).await;
            bench.ended(&thread).await;
            assert!(bench.started().is_empty(), "{mode:?}");
        }
        // A no holds until full access is given: that is the later word.
        bench.send(&thread).await;
        bench.answer(&thread, DecisionKind::Deny).await;
        assert_eq!(bench.ended(&thread).await, (done, 5));
        for (mode, starts, effort) in [
            (PermissionMode::AskAll, ProjectFiles::LeftOut, "low"),
            (PermissionMode::FullAccess, ProjectFiles::Allowed, "high"),
        ] {
            bench.started();
            bench.mode(&thread, mode).await;
            bench.effort(&thread, effort).await;
            bench.send(&thread).await;
            assert_eq!(bench.ended(&thread).await, (done, 5));
            assert_eq!(bench.started(), [starts]);
        }
    }

    #[tokio::test]
    async fn what_can_change_without_a_trace_is_asked_about_each_time() {
        let bench = Bench::new(false);
        let project = bench.project("project", "serve");
        let large = " ".repeat(5 * 1024 * 1024);
        std::fs::write(project.join("agent.json"), large).unwrap();
        let thread = new_thread(&bench.core, &project).await;
        for (n, effort) in ["low", "high"].into_iter().enumerate() {
            bench.effort(&thread, effort).await;
            bench.send(&thread).await;
            let asked = bench.answer(&thread, DecisionKind::AllowOnce).await;
            let reason = asked.detail["decision_reason"].as_str().unwrap();
            assert!(reason.contains("so you are asked again"), "{reason}");
            assert_eq!(bench.ended(&thread).await, (TurnStatus::Completed, n + 1));
            assert_eq!(bench.started(), [ProjectFiles::Allowed]);
        }
        assert_eq!(bench.commands(&project).await, "LeftOut");
    }

    #[tokio::test]
    async fn a_yes_is_kept_when_the_agent_fails_to_start() {
        let bench = Bench::new(false);
        let project = bench.project("project", "serve");
        bench.agent.fails.store(true, Ordering::SeqCst);
        let thread = bench.start(&project).await;
        bench.answer(&thread, DecisionKind::AllowOnce).await;
        assert_eq!(bench.ended(&thread).await, (TurnStatus::Failed, 1));
        bench.agent.fails.store(false, Ordering::SeqCst);
        bench.send(&thread).await;
        assert_eq!(bench.ended(&thread).await, (TurnStatus::Completed, 1));
        assert_eq!(bench.started(), [ProjectFiles::Allowed; 2]);
    }

    #[tokio::test]
    async fn what_changed_while_it_was_asked_is_not_the_agents_change() {
        let bench = Bench::new(false);
        let project = bench.project("project", "serve");
        git(&project, &["init", "-q"]);
        let thread = bench.start(&project).await;
        bench.asked(&thread).await;
        std::fs::write(project.join("mine.txt"), "mine").unwrap();
        bench.answer(&thread, DecisionKind::AllowOnce).await;
        bench.ended(&thread).await;
        let (_, turns, _, _) = thread_snapshot(&bench.core, &thread.id);
        let before = turns[0].checkpoint_before.clone().unwrap();
        let file = format!("{before}:mine.txt");
        assert_eq!(git(&project, &["show", &file]), "mine");
    }

    #[tokio::test]
    async fn it_is_asked_after_the_worktrees_setup() {
        let bench = Bench::new(false);
        let project = bench.project("project", "serve");
        let config = project.join(".aere-agents/config.toml");
        std::fs::create_dir_all(config.parent().unwrap()).unwrap();
        std::fs::write(config, "[worktree]\nsetup = \"echo a > made.txt\"\n").unwrap();
        git(&project, &["init", "-q", "-b", "main"]);
        git(&project, &["add", "."]);
        git(&project, &["commit", "-qm", "all"]);
        let thread = new_thread(&bench.core, &project).await;
        let own_worktree = Request::SetThreadWorkspace {
            thread_id: thread.id.clone(),
            worktree: true,
            base: None,
        };
        bench.core.handle(own_worktree).await.unwrap();
        bench.send(&thread).await;
        let setup = bench.answer(&thread, DecisionKind::AllowOnce).await;
        assert!(setup.title.starts_with("Worktree setup: "));
        let files = async {
            loop {
                let asked = bench.asked(&thread).await;
                if asked.id != setup.id {
                    return asked;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        };
        assert_eq!(files.await.title, "Project settings for Fake: agent.json");
        let (now, _, _, _) = thread_snapshot(&bench.core, &thread.id);
        assert!(Path::new(&now.cwd).join("made.txt").exists());
        assert!(bench.started().is_empty());
        bench.answer(&thread, DecisionKind::AllowOnce).await;
        assert_eq!(bench.ended(&thread).await, (TurnStatus::Completed, 2));
        assert_eq!(bench.started(), [ProjectFiles::Allowed]);
        // The worktree is the project's.
        assert_eq!(bench.commands(Path::new(&now.cwd)).await, "Allowed");
        let right_there = new_thread(&bench.core, &project).await;
        assert_eq!(Path::new(&right_there.cwd), project);
        assert_eq!(bench.commands(&project).await, "Allowed");
    }

    #[tokio::test]
    async fn another_agent_is_asked_about_anew_in_the_same_thread() {
        let bench = Bench::new(false);
        let project = bench.project("project", "serve");
        let done = TurnStatus::Completed;
        let thread = bench.start(&project).await;
        bench.answer(&thread, DecisionKind::AllowOnce).await;
        assert_eq!(bench.ended(&thread).await, (done, 1));
        let other = Request::SetThreadHarness {
            thread_id: thread.id.clone(),
            harness: HarnessId::claude(),
            model: None,
            effort: None,
        };
        bench.core.handle(other).await.unwrap();
        bench.send(&thread).await;
        bench.answer(&thread, DecisionKind::Deny).await;
        assert_eq!(bench.ended(&thread).await, (done, 2));
        let (first, second) = (ProjectFiles::Allowed, ProjectFiles::LeftOut);
        assert_eq!(bench.started(), [first, second]);
    }

    #[tokio::test]
    async fn full_access_ends_only_once_nothing_runs_on_with_what_it_let_in() {
        let bench = Bench::new(false);
        let project = bench.project("project", "serve");
        let thread = new_thread(&bench.core, &project).await;
        bench.mode(&thread, PermissionMode::FullAccess).await;
        let send = Request::SendMessage {
            thread_id: thread.id.clone(),
            text: "bgagents".into(),
            attachments: vec![],
        };
        bench.core.handle(send).await.unwrap();
        wait_for(&bench.core, &thread.id, |t, turns| {
            !t.waiting_on.is_empty() && turns.iter().all(|t| t.status.is_terminal())
        })
        .await;
        let ask_all = Request::SetPermissionMode {
            thread_id: thread.id.clone(),
            mode: Some(PermissionMode::AskAll),
            id: None,
            agent: None,
        };
        let answer = bench.core.handle(ask_all).await;
        let (now, _, _, _) = thread_snapshot(&bench.core, &thread.id);
        match answer {
            Err(refused) => {
                assert_eq!(refused.code, ErrorCode::Conflict);
                assert_eq!(now.permission_mode, Some(PermissionMode::FullAccess));
            }
            // This computer was so slow that they are done.
            Ok(_) => assert!(now.waiting_on.is_empty()),
        }
    }

    /// New threads have full access here. One that is left to the agent
    /// itself has not.
    #[tokio::test]
    async fn an_agent_left_to_itself_is_asked_about_whatever_new_threads_may() {
        let bench = Bench::new(false);
        let project = bench.project("project", "serve");
        let full = Request::ChangeSetting {
            key: "harness.claude.default_permission_mode".into(),
            value: serde_json::json!("full-access"),
        };
        bench.core.handle(full).await.unwrap();
        let thread = new_thread(&bench.core, &project).await;
        let other = Request::SetThreadHarness {
            thread_id: thread.id.clone(),
            harness: HarnessId::claude(),
            model: None,
            effort: None,
        };
        bench.core.handle(other).await.unwrap();
        let (thread, _, _, _) = thread_snapshot(&bench.core, &thread.id);
        assert_eq!(thread.permission_mode, Some(PermissionMode::FullAccess));
        bench.mode(&thread, None).await;
        let commands = bench.commands_of(HarnessId::claude(), &project).await;
        assert_eq!(commands, "LeftOut");
        bench.send(&thread).await;
        bench.answer(&thread, DecisionKind::Deny).await;
        assert_eq!(bench.ended(&thread).await, (TurnStatus::Completed, 1));
        assert_eq!(bench.started(), [ProjectFiles::LeftOut]);
    }

    #[tokio::test]
    async fn a_yes_is_for_one_agent_one_project_and_these_very_words() {
        let bench = Bench::new(false);
        let core = &bench.core;
        let one = |name: &str, whole: Option<&str>| Brought {
            file: "a.json".into(),
            name: name.into(),
            what: "the same".into(),
            whole: whole.map(str::to_owned),
            is_cut: false,
        };
        let (project, agent) = ("p\n4 /one".to_owned(), HarnessId::claude());
        let yes = [one("a", Some("x")), one("b", Some("y"))];
        core.approve_files(&project, &agent, &yes);
        assert!(core.files_approved(&project, &agent, &yes));
        assert!(!core.files_approved("p\n4 /two", &agent, &yes));
        assert!(!core.files_approved(&project, &bench.agent.id(), &yes));
        for other in [
            vec![one("a", Some("x"))],
            vec![one("a", Some("x")), one("b", Some("z"))],
            vec![one("a", Some("x")), one("c", Some("y"))],
            vec![one("ax", Some("")), one("b", Some("y"))],
            vec![one("a", Some("x")), one("b", None)],
        ] {
            assert!(!core.files_approved(&project, &agent, &other), "{other:?}");
        }
        core.approve_files(&project, &agent, &[one("a", None)]);
        assert!(!core.files_approved(&project, &agent, &[one("a", None)]));
        // Kept for the next start, apart from the project's own commands.
        let again = Bench::core(&bench.dir.join("again"), &bench.agent);
        assert!(!again.files_approved(&project, &agent, &yes));
        let kept = |core: &Core| core.opts().paths.as_ref().unwrap().private_dir();
        let file = "commands-allowed.json";
        std::fs::copy(kept(core).join(file), kept(&again).join(file)).unwrap();
        let again = Bench::core(&bench.dir.join("again"), &bench.agent);
        assert!(again.files_approved(&project, &agent, &yes));
        let print = print_of(&yes).unwrap();
        assert!(!again.is_allowed(&project, &print));
    }

    #[test]
    fn what_lies_in_a_workbenchs_folders_is_asked_about_too() {
        let bench = Bench::new(false);
        let at = bench.dir.join("bench");
        let app = bench.project("bench/app", "run-app");
        let site = bench.project("site", "run-site");
        let part = |name: &str, folder: &Path, copy| loft_protocol::WorkbenchPart {
            name: name.into(),
            folder: folder.to_string_lossy().into_owned(),
            copy,
        };
        let copy = loft_protocol::PartCopy {
            repo: "/code/app".into(),
            branch: "aere/x".into(),
            base: "main".into(),
        };
        let workspace = ThreadWorkspace::Workbench {
            path: at.to_string_lossy().into_owned(),
            parts: vec![part("app", &app, Some(copy)), part("web", &site, None)],
        };
        // (Off this thread, which everything else here waits for.)
        let core = &bench.core;
        let found = |workspace: &ThreadWorkspace| {
            std::thread::scope(|scope| {
                let find = || core.project_files(&bench.agent, &at, workspace);
                scope.spawn(find).join().unwrap()
            })
        };
        let brought = found(&workspace);
        let files: Vec<&str> = brought.iter().map(|b| b.file.as_str()).collect();
        assert_eq!(files, ["app/agent.json", "web/agent.json"]);
        assert!(brought[1].what.contains("run-site"));
        assert!(!Core::leaves_out(&bench.agent, &brought, &workspace));
        assert!(found(&ThreadWorkspace::Local).is_empty());
        // Its own file can be left out, as anywhere else.
        bench.project("bench", "run-all");
        let own = found(&ThreadWorkspace::Local);
        assert_eq!(own.len(), 1);
        assert!(Core::leaves_out(&bench.agent, &own, &workspace));
    }

    #[test]
    fn the_card_says_what_an_answer_does() {
        let brought = |file: &str| Brought {
            file: file.into(),
            name: String::new(),
            what: "x".into(),
            whole: Some("x".into()),
            is_cut: false,
        };
        let asks = |needs_them, brings: &Brings| {
            let agent = Agent {
                needs_them,
                ..Default::default()
            };
            request(
                &ThreadId::new(),
                None,
                &agent,
                brings,
                &ThreadWorkspace::Local,
            )
        };
        let ask = |needs_them, own: &[Brought]| {
            let (own, given) = (own.to_vec(), Vec::new());
            let filters = Vec::new();
            asks(
                needs_them,
                &Brings {
                    own,
                    given,
                    filters,
                },
            )
        };
        let (yes, no, stop) = (
            DecisionKind::AllowOnce,
            DecisionKind::Deny,
            DecisionKind::DenyAndStop,
        );
        let card = ask(false, &["a", "a", "b", "c", "d", "e"].map(brought));
        assert_eq!(card.title, "Project settings for Fake: a, b, c and 2 more");
        assert_eq!(card.options, [yes, no, stop]);
        assert_eq!(
            card.detail["decision_reason"],
            "Fake starts or allows these by itself. Allowed, it does so in this project and folder without \
             asking until they change. Denied, Fake starts without this project's settings, and \
             may not see its instructions."
        );
        let card = ask(true, &[brought("a")]);
        assert_eq!(card.title, "Project settings for Fake: a");
        assert_eq!(card.options, [yes, stop]);
        let reason = card.detail["decision_reason"].as_str().unwrap();
        assert!(
            reason.ends_with("Fake can't start without them."),
            "{reason}"
        );
        // What the person gave can always stay away.
        let own = Vec::new();
        let given = vec![vec![brought("a")], vec![brought("b")]];
        let filters = Vec::new();
        let card = asks(
            true,
            &Brings {
                own,
                given,
                filters,
            },
        );
        assert_eq!(card.title, "Project settings for Fake: a, b");
        assert_eq!(card.options, [yes, no, stop]);
        let reason = card.detail["decision_reason"].as_str().unwrap();
        assert!(
            reason.ends_with("starts without those folders and skills."),
            "{reason}"
        );
    }
}
