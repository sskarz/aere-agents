// Added for Aere Agents.
//! The pull requests that agents' answers name, as the person's own `gh` knows them: open, a draft, merged or closed. Asked for by the app
//! that shows the answer, so nothing here goes on by itself. An answer can name any number of them, hence the limits.

use crate::{Core, CoreResult, lock};
use loft_protocol::{
    ItemBody, MAX_NAMED_PULLS, NamedPull, PullRequestState, Response, SeenPull, Thread, ThreadId,
    ThreadWorkspace,
};
use serde::Deserialize;
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::Semaphore;
use tokio::time::Instant;

/// So long an open one, or a draft, is taken to be that. A merged or closed one stays so. (The app asks again after two minutes, counted from
/// when it asked, and this from the answer.)
const OPEN_FOR: Duration = Duration::from_secs(90);
/// So long there is no such pull request.
const MISSING_FOR: Duration = Duration::from_secs(30 * 60);
/// One that GitHub gave no answer about isn't asked about again for so long,
const FAILED_FOR: Duration = Duration::from_secs(5 * 60);
/// and none at all, once `gh` isn't there or isn't signed in.
const WITHOUT_GH_FOR: Duration = Duration::from_secs(10 * 60);
/// `gh` runs at a time.
const AT_ONCE: usize = 3;
/// The person's allowance with GitHub is theirs: at most so many questions in so long.
const MOST_ASKED: usize = 60;
const ASKED_IN: Duration = Duration::from_secs(10 * 60);
/// So many are remembered.
const MOST_KNOWN: usize = 1_000;
const TIMEOUT: Duration = Duration::from_secs(20);
const GIT_TIMEOUT: Duration = Duration::from_secs(10);
const TITLE_CHARACTERS: usize = 200;

pub(crate) struct NamedPulls {
    state: Mutex<State>,
    running: Semaphore,
}

impl Default for NamedPulls {
    fn default() -> Self {
        Self {
            state: Mutex::default(),
            running: Semaphore::new(AT_ONCE),
        }
    }
}

#[derive(Default)]
struct State {
    known: HashMap<Key, Known>,
    /// Those that are being asked about, so that it is done once.
    asking: HashMap<Key, Arc<tokio::sync::Mutex<()>>>,
    /// When GitHub was asked lately.
    asked: VecDeque<Instant>,
    without_gh_until: Option<Instant>,
    /// The repositories of folders. What isn't on GitHub is `None`.
    repos: HashMap<PathBuf, Option<String>>,
}

/// `owner/name` in small letters, and the number.
type Key = (String, u32);

fn key(repo: &str, number: u32) -> Key {
    (repo.to_ascii_lowercase(), number)
}

struct Known {
    at: Instant,
    what: What,
}

#[derive(Clone)]
enum What {
    Pull(PullRequestState, String),
    Missing,
    NoAnswer,
}

impl Known {
    fn holds(&self, now: Instant) -> bool {
        let time = match &self.what {
            What::Pull(PullRequestState::Merged | PullRequestState::Closed, _) => return true,
            What::Pull(..) => OPEN_FOR,
            What::Missing => MISSING_FOR,
            What::NoAnswer => FAILED_FOR,
        };
        now.duration_since(self.at) < time
    }
}

impl State {
    /// What is known of it, also when it may have changed since.
    fn seen(&self, repo: &str, number: u32) -> Option<SeenPull> {
        let known = self.known.get(&key(repo, number))?;
        let (state, title) = match &known.what {
            What::Pull(state, title) => (Some(*state), title.clone()),
            What::Missing => (None, String::new()),
            What::NoAnswer => return None,
        };
        Some(SeenPull {
            repo: repo.to_owned(),
            number,
            state,
            title,
        })
    }

    /// Whether GitHub may be asked now; then it counts as asked.
    fn may_ask(&mut self, now: Instant) -> bool {
        if self.without_gh_until.is_some_and(|until| now < until) {
            return false;
        }
        while self
            .asked
            .front()
            .is_some_and(|at| now.duration_since(*at) >= ASKED_IN)
        {
            self.asked.pop_front();
        }
        let may = self.asked.len() < MOST_ASKED;
        if may {
            self.asked.push_back(now);
        }
        may
    }

    fn learn(&mut self, key: Key, now: Instant, what: What) {
        // No answer now takes nothing back that was one.
        if matches!(what, What::NoAnswer)
            && let Some(known) = self.known.get_mut(&key)
            && !matches!(known.what, What::NoAnswer)
        {
            // (Asked again when a new answer about it would be.)
            known.at = now;
            return;
        }
        if self.known.len() >= MOST_KNOWN && !self.known.contains_key(&key) {
            let oldest = self.known.iter().min_by_key(|(_, known)| known.at);
            if let Some(oldest) = oldest.map(|(key, _)| key.clone()) {
                self.known.remove(&oldest);
            }
        }
        self.known.insert(key, Known { at: now, what });
    }
}

/// What came of asking.
enum Asked {
    Got(What),
    WithoutGh,
}

/// Letters, digits and what else GitHub has in names: it becomes a part of an address.
fn is_repo(name: &str) -> bool {
    let is_in = |text: &str, more: &str, most: usize| {
        (1..=most).contains(&text.len())
            && text
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || more.contains(c))
    };
    name.split_once('/').is_some_and(|(owner, name)| {
        is_in(owner, "-", 39)
            && !owner.starts_with('-')
            && is_in(name, "-_.", 100)
            && !name.ends_with('.')
    })
}

/// `owner/name` of a repository on GitHub, from the address of a remote.
fn repo_of_remote(address: &str) -> Option<String> {
    let mut rest = address.trim();
    if let Some((scheme, after)) = rest.split_once("://") {
        if !["https", "http", "ssh", "git", "git+ssh"]
            .iter()
            .any(|known| scheme.eq_ignore_ascii_case(known))
        {
            return None;
        }
        rest = after;
    }
    // Who signs in there, before the host.
    if let Some((_, after)) = rest.split_once('@').filter(|(who, _)| !who.contains('/')) {
        rest = after;
    }
    let (host, path) = rest.split_at(rest.find([':', '/'])?);
    let is_github = ["github.com", "www.github.com"]
        .iter()
        .any(|known| host.eq_ignore_ascii_case(known));
    let mut parts = path[1..].split('/').filter(|part| !part.is_empty());
    let (owner, name) = (parts.next()?, parts.next()?);
    if !is_github || parts.next().is_some() {
        return None;
    }
    let is_git = name.len() > 4 && name.to_ascii_lowercase().ends_with(".git");
    let name = if is_git {
        name.get(..name.len() - 4)?
    } else {
        name
    };
    let repo = format!("{owner}/{name}");
    is_repo(&repo).then_some(repo)
}

fn command(program: &Path, env: &HashMap<String, String>) -> tokio::process::Command {
    let mut command = tokio::process::Command::new(program);
    command
        .env_clear()
        .envs(env)
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .kill_on_drop(true);
    command
}

async fn ask_github(gh: &Path, env: &HashMap<String, String>, repo: &str, number: u32) -> Asked {
    let mut ask = command(gh, env);
    ask.env("GH_PROMPT_DISABLED", "1")
        .env("GH_NO_UPDATE_NOTIFIER", "1")
        .args(["api", "--hostname", "github.com"])
        .arg(format!("repos/{repo}/pulls/{number}"))
        .args([
            "--jq",
            "{state: .state, draft: .draft, merged: .merged, title: .title}",
        ]);
    let out = match tokio::time::timeout(TIMEOUT, ask.output()).await {
        Ok(Ok(out)) => out,
        Ok(Err(_)) => return Asked::WithoutGh,
        Err(_) => return Asked::Got(What::NoAnswer),
    };
    let said = String::from_utf8_lossy(&out.stdout);
    if !out.status.success() {
        // `gh api` prints GitHub's own answer, and that there is none is one too.
        return if said.contains("Not Found") {
            Asked::Got(What::Missing)
        } else if out.status.code() == Some(4) {
            // Not signed in.
            Asked::WithoutGh
        } else {
            Asked::Got(What::NoAnswer)
        };
    }
    #[derive(Deserialize)]
    struct Pull {
        state: String,
        #[serde(default)]
        draft: Option<bool>,
        #[serde(default)]
        merged: Option<bool>,
        #[serde(default)]
        title: Option<String>,
    }
    Asked::Got(match serde_json::from_str::<Pull>(&said) {
        Ok(pull) => {
            let state = if pull.merged == Some(true) {
                PullRequestState::Merged
            } else if pull.state.eq_ignore_ascii_case("closed") {
                PullRequestState::Closed
            } else if pull.draft == Some(true) {
                PullRequestState::Draft
            } else {
                PullRequestState::Open
            };
            let title = pull.title.unwrap_or_default();
            What::Pull(state, title.chars().take(TITLE_CHARACTERS).collect())
        }
        Err(_) => What::NoAnswer,
    })
}

impl Core {
    pub(crate) async fn look_up_pulls(
        self: &Arc<Self>,
        thread: &ThreadId,
        mut pulls: Vec<NamedPull>,
        from_afar: bool,
    ) -> CoreResult<Response> {
        let thread = self.load_thread(thread)?;
        let repo = self.on_github(&thread).await;
        pulls.truncate(MAX_NAMED_PULLS);
        // A browser elsewhere sees with the person's `gh` what the chat is about, and no other repository of theirs.
        if from_afar {
            let named = self.named_pulls_in(&thread, &pulls)?;
            pulls.retain(|pull| match &pull.repo {
                Some(other) => {
                    let is_here = |repo: &String| repo.eq_ignore_ascii_case(other);
                    repo.as_ref().is_some_and(is_here) || named.contains(&key(other, pull.number))
                }
                None => true,
            });
        }
        let mut named = HashSet::new();
        let pulls: Vec<(String, u32)> = pulls
            .into_iter()
            .filter_map(|pull| Some((pull.repo.or_else(|| repo.clone())?, pull.number)))
            .filter(|(repo, number)| is_repo(repo) && named.insert(key(repo, *number)))
            .collect();
        let mut looks = tokio::task::JoinSet::new();
        for (repo, number) in pulls.clone() {
            let core = self.clone();
            looks.spawn(async move { core.look_up_pull(&repo, number).await });
        }
        looks.join_all().await;
        let state = lock(&self.named_pulls.state);
        let seen = pulls
            .iter()
            .filter_map(|(repo, number)| state.seen(repo, *number));
        Ok(Response::Pulls {
            repo,
            pulls: seen.collect(),
        })
    }

    /// Which of `pulls` an answer in the chat has the address of.
    fn named_pulls_in(&self, thread: &Thread, pulls: &[NamedPull]) -> CoreResult<HashSet<Key>> {
        let items = self.with_store(|s| s.items(&thread.id))?;
        let answers = items.iter().filter_map(|item| match &item.body {
            ItemBody::AssistantMessage { text } => Some(text.to_ascii_lowercase()),
            _ => None,
        });
        let answers: Vec<_> = answers.collect();
        let is_named = |key: &Key| {
            let address = format!("github.com/{}/pull/{}", key.0, key.1);
            let goes_on = |after: &str| after.starts_with(|c: char| c.is_ascii_digit());
            answers.iter().any(|text| {
                let mut places = text.match_indices(&address);
                places.any(|(at, _)| !goes_on(&text[at + address.len()..]))
            })
        };
        let keys = pulls
            .iter()
            .filter_map(|pull| Some(key(pull.repo.as_ref()?, pull.number)));
        Ok(keys.filter(is_named).collect())
    }

    /// Asks GitHub about it, unless what is known still holds.
    async fn look_up_pull(&self, repo: &str, number: u32) {
        let key = key(repo, number);
        let holds = |state: &State| {
            let known = state.known.get(&key);
            known.is_some_and(|known| known.holds(Instant::now()))
        };
        let turn = {
            let mut state = lock(&self.named_pulls.state);
            if holds(&state) {
                return;
            }
            // Nobody waits for these any more.
            state.asking.retain(|_, turn| Arc::strong_count(turn) > 1);
            state.asking.entry(key.clone()).or_default().clone()
        };
        let _turn = turn.lock().await;
        let Ok(_running) = self.named_pulls.running.acquire().await else {
            return;
        };
        {
            let mut state = lock(&self.named_pulls.state);
            if holds(&state) || !state.may_ask(Instant::now()) {
                return;
            }
        }
        let env = self.env_async().await;
        let path = env.get("PATH").map(String::as_str).unwrap_or_default();
        let asked = match loft_config::which("gh", path) {
            Some(gh) => ask_github(&gh, &env, repo, number).await,
            None => Asked::WithoutGh,
        };
        let now = Instant::now();
        let mut state = lock(&self.named_pulls.state);
        match asked {
            Asked::Got(what) => state.learn(key, now, what),
            Asked::WithoutGh => state.without_gh_until = Some(now + WITHOUT_GH_FOR),
        }
    }

    /// The one repository on GitHub that the folders of the chat lead to.
    async fn on_github(&self, thread: &Thread) -> Option<String> {
        let project = self.project(&thread.project_id).ok();
        let own = || match &thread.folder {
            Some(folder) => Some(PathBuf::from(folder)),
            None => project.map(|project| PathBuf::from(project.root_path)),
        };
        let mut folders: Vec<_> = match &thread.workspace {
            ThreadWorkspace::Workbench { parts, .. } => parts
                .iter()
                .map(|part| PathBuf::from(&part.folder))
                .collect(),
            ThreadWorkspace::NewWorkbench { parts } => {
                parts.iter().map(|part| PathBuf::from(&part.path)).collect()
            }
            _ => [PathBuf::from(&thread.cwd)]
                .into_iter()
                .chain(own())
                .collect(),
        };
        folders.dedup();
        let mut found: Option<String> = None;
        for folder in folders {
            let Some(repo) = self.repo_of_folder(folder).await else {
                continue;
            };
            match &found {
                Some(other) if !other.eq_ignore_ascii_case(&repo) => return None,
                _ => found = Some(repo),
            }
        }
        found
    }

    async fn repo_of_folder(&self, folder: PathBuf) -> Option<String> {
        if let Some(known) = lock(&self.named_pulls.state).repos.get(&folder) {
            return known.clone();
        }
        let env = self.env_async().await;
        let path = env.get("PATH").map(String::as_str).unwrap_or_default();
        let git = loft_config::which("git", path)?;
        let mut ask = command(&git, &env);
        ask.arg("-C")
            .arg(&folder)
            .args(["remote", "get-url", "origin"]);
        let answer = tokio::time::timeout(GIT_TIMEOUT, ask.output()).await;
        let out = answer.ok()?.ok()?;
        let repo = repo_of_remote(&String::from_utf8_lossy(&out.stdout));
        let repo = repo.filter(|_| out.status.success());
        let mut state = lock(&self.named_pulls.state);
        if state.repos.len() >= MOST_KNOWN {
            state.repos.clear();
        }
        state.repos.insert(folder, repo.clone());
        repo
    }
}

#[cfg(test)]
mod tests;
