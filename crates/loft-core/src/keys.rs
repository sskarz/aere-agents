// Changed for Aere Agents: new here.
//! The person's own keys (Settings ▸ Agents): for services whose models they
//! pay for themselves, and the address of a server of theirs. They are for
//! OpenCode, which gets them as it documents it: in its environment.
//!
//! - **Kept** in `<home>/private/keys.json`, beside the app's key, which only
//!   the person's account can read. No answer, log or argument holds one: a
//!   window is told how a key begins and its last four characters.
//! - **Checked** with its own service before it is kept, and with no other. A
//!   key goes over an encrypted line, or to this computer.
//! - **The person's own comes first:** what their login shell or the agent's
//!   settings set is never replaced.

mod openrouter;

use crate::asks::{self, Ask, NoAnswer, Web, is_here};
use crate::{Core, CoreResult, lock};
use loft_protocol::{
    ErrorBody, ErrorCode, HarnessId, KeyAnswer, KeyChange, KeyCheck, KeyService, LocalServer,
    Response, SecretString, ServiceKey, ServiceKeys,
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::watch;
use url::Url;

const LONGEST_KEY: usize = 512;
const SHORTEST_KEY: usize = 16;
/// A server of the person's own may want a short one.
const SHORTEST_OF_SERVER: usize = 8;
const LONGEST_ADDRESS: usize = 512;
/// A service has this long to answer,
const SERVICE_WITHIN: Duration = Duration::from_secs(15);
/// and a server of the person's this long: it answers at once or not at all.
const SERVER_WITHIN: Duration = Duration::from_secs(3);
/// More than this of what a service says about a refused key isn't looked at.
const LONGEST_REASON: usize = 8 * 1024;

/// Where OpenCode reads a setting that is in no file,
const CONFIG: &str = "OPENCODE_CONFIG_CONTENT";
/// the person's own word where theirs are,
const CONFIG_FILE: &str = "OPENCODE_CONFIG";
/// and what holds the key of their server, by the name that setting gives it.
const SERVER_KEY: &str = "AERE_LOCAL_MODEL_KEY";

const STOPPED: &str = "It was stopped.";

/// One of them, as the file has it.
#[derive(Clone, Default, PartialEq, Serialize, Deserialize)]
struct Kept {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    key: Option<SecretString>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    server: Option<LocalServer>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    address: Option<String>,
    #[serde(default)]
    is_connected: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    check: Option<KeyCheck>,
}

type All = BTreeMap<KeyService, Kept>;

/// The file with them.
#[derive(Default)]
struct Read {
    all: All,
    /// What a newer Aere kept there and this one doesn't know: it stays.
    unknown: serde_json::Map<String, serde_json::Value>,
    /// It is there and couldn't be read: nothing is written over it.
    is_closed: bool,
}

pub(crate) struct Keys {
    /// `None`: they are kept only as long as the engine runs (tests).
    file: Option<PathBuf>,
    kept: Mutex<All>,
    unknown: serde_json::Map<String, serde_json::Value>,
    is_closed: bool,
    web: Option<Arc<dyn Web>>,
    /// Which change is the last that the person began: one that was stopped
    /// while its service was asked keeps nothing.
    round: AtomicU64,
    waiting: Mutex<Option<openrouter::Waiting>>,
    /// The round in which one was last removed.
    removed: Mutex<BTreeMap<KeyService, u64>>,
    changed: watch::Sender<()>,
}

/// What came of asking. `Problem` says it for the person.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Found {
    Works,
    Models(u32),
    Refused,
    NotRunning,
    Problem(String),
}

impl Found {
    fn check(&self) -> KeyCheck {
        match self {
            Self::Works => KeyCheck::Works,
            Self::Models(count) => KeyCheck::Models(*count),
            Self::Refused => KeyCheck::Refused,
            Self::NotRunning => KeyCheck::NotRunning,
            Self::Problem(_) => KeyCheck::Problem,
        }
    }

    /// Why nothing is kept, and whether the person may keep it all the same.
    fn why_not(&self, whose: &str) -> Option<(String, bool)> {
        match self {
            Self::Works | Self::Models(_) => None,
            Self::Refused => Some((
                format!(
                    "{whose} refused this key, so it wasn't saved. Check that you copied all of it."
                ),
                false,
            )),
            Self::NotRunning => {
                let why = "Nothing answers at that address yet. Start the server, then try again.";
                Some((why.into(), false))
            }
            Self::Problem(why) => Some((why.clone(), true)),
        }
    }
}

fn name(service: KeyService) -> &'static str {
    match service {
        KeyService::OpenRouter => "OpenRouter",
        KeyService::Anthropic => "Anthropic",
        KeyService::OpenAi => "OpenAI",
        KeyService::Gemini => "Gemini",
        KeyService::Local => "Local model",
    }
}

/// How a key of this service begins. That much of one is shown.
fn begins(service: KeyService) -> &'static str {
    match service {
        KeyService::OpenRouter => "sk-or-",
        KeyService::Anthropic => "sk-ant-",
        KeyService::OpenAi => "sk-",
        KeyService::Gemini | KeyService::Local => "",
    }
}

/// Every variable OpenCode reads this service's key from. Ours goes into the
/// first, unless the person has set one of them.
fn variables(service: KeyService) -> &'static [&'static str] {
    match service {
        KeyService::OpenRouter => &["OPENROUTER_API_KEY"],
        KeyService::Anthropic => &["ANTHROPIC_API_KEY"],
        KeyService::OpenAi => &["OPENAI_API_KEY"],
        KeyService::Gemini => &[
            "GEMINI_API_KEY",
            "GOOGLE_GENERATIVE_AI_API_KEY",
            "GOOGLE_API_KEY",
        ],
        KeyService::Local => &[],
    }
}

/// What is wrong with `key` before anybody is asked. It says nothing of it.
fn wrong_with(key: &str, service: KeyService) -> Option<String> {
    let why = if key.is_empty() {
        "Paste a key first."
    } else if key.chars().count() > LONGEST_KEY {
        "That is too long to be a key."
    } else if key.contains(|c: char| c.is_whitespace() || c.is_control()) {
        "A key has no spaces or line breaks."
    } else if !key.is_ascii() {
        "A key uses only plain letters and digits."
    } else if service == KeyService::Local && key.len() < SHORTEST_OF_SERVER {
        "That is too short to be a key. Paste the whole key, or leave it out."
    } else if service != KeyService::Local && key.len() < SHORTEST_KEY {
        "That is too short to be a key."
    } else if !key.starts_with(begins(service)) {
        let (name, begins) = (name(service), begins(service));
        return Some(format!("An {name} key starts with {begins}."));
    } else {
        return None;
    };
    Some(why.into())
}

/// The address of a server: without a password, a question or a slash at
/// its end.
fn address(typed: &str) -> Option<Url> {
    let typed = typed.trim();
    if typed.is_empty() || typed.len() > LONGEST_ADDRESS {
        return None;
    }
    let mut url = Url::parse(typed).ok()?;
    let is_plain = matches!(url.scheme(), "http" | "https")
        && url.host_str().is_some_and(|host| !host.is_empty())
        && url.username().is_empty()
        && url.password().is_none()
        && url.query().is_none()
        && url.fragment().is_none()
        && url.port() != Some(0);
    if !is_plain {
        return None;
    }
    let path = url.path().trim_end_matches('/').to_owned();
    url.set_path(&path);
    Some(url)
}

fn written(address: &Url) -> String {
    address.as_str().trim_end_matches('/').to_owned()
}

/// A key never crosses a network for everybody to read.
fn may_carry_key(address: &Url) -> bool {
    address.scheme() == "https" || is_here(address)
}

fn usual_port(server: LocalServer) -> Option<u16> {
    match server {
        LocalServer::Ollama => Some(11434),
        LocalServer::LmStudio => Some(1234),
        LocalServer::Other => None,
    }
}

fn usual_address(server: LocalServer) -> Option<Url> {
    let port = usual_port(server)?;
    Url::parse(&format!("http://127.0.0.1:{port}")).ok()
}

impl Keys {
    pub fn new(file: Option<PathBuf>, web: Option<Arc<dyn Web>>) -> Self {
        let read = file.as_ref().map(read).unwrap_or_default();
        Self {
            file,
            kept: Mutex::new(read.all),
            unknown: read.unknown,
            is_closed: read.is_closed,
            web,
            round: AtomicU64::default(),
            waiting: Mutex::default(),
            removed: Mutex::default(),
            changed: watch::Sender::default(),
        }
    }

    /// Hears of every change to what is shown.
    pub(crate) fn changes(&self) -> watch::Receiver<()> {
        self.changed.subscribe()
    }

    pub(crate) fn shown(&self) -> Vec<ServiceKey> {
        let kept = lock(&self.kept);
        let shown = kept.iter().map(|(&service, one)| ServiceKey {
            service,
            server: one.server,
            shown: match &one.address {
                Some(address) => address.clone(),
                None => masked(service, one.key.as_ref()),
            },
            is_connected: one.is_connected,
            has_key: one.key.is_some(),
            check: one.check.unwrap_or(KeyCheck::Unknown),
        });
        shown.collect()
    }

    /// Change what is kept, in the file first.
    fn change(&self, change: impl FnOnce(&mut All)) -> std::io::Result<()> {
        let mut kept = lock(&self.kept);
        let mut now = kept.clone();
        change(&mut now);
        if now == *kept {
            return Ok(());
        }
        if let Some(file) = &self.file {
            if let Some(dir) = file.parent() {
                loft_config::private_dir(dir)?;
            }
            if self.is_closed {
                return Err(std::io::Error::other(
                    "the file with the keys can't be read",
                ));
            }
            let mut whole = self.unknown.clone();
            for (service, one) in &now {
                if let serde_json::Value::String(name) = serde_json::to_value(service)? {
                    whole.insert(name, serde_json::to_value(one)?);
                }
            }
            loft_config::replace_private(file, &serde_json::to_vec(&whole)?)?;
        }
        *kept = now;
        self.changed.send_replace(());
        Ok(())
    }

    /// One that is still being tried isn't kept after all.
    fn remove(&self, service: KeyService) -> std::io::Result<()> {
        self.change(|all| {
            // (Under the lock, as for Cancel.)
            let round = self.round.load(Ordering::SeqCst);
            lock(&self.removed).insert(service, round);
            all.remove(&service);
        })
    }

    /// Whether `round` is still the last that the person began.
    fn is_on(&self, round: u64) -> bool {
        self.round.load(Ordering::SeqCst) == round
    }

    fn begin(&self) -> u64 {
        // (First: a page that is just being asked for sees by it that it isn't wanted any more.)
        let round = self.round.fetch_add(1, Ordering::SeqCst) + 1;
        self.stop_waiting();
        round
    }

    fn stop_waiting(&self) {
        // (Dropped, it stops listening.)
        drop(lock(&self.waiting).take());
    }

    /// Keep it, unless the person stopped that round meanwhile.
    fn keep(&self, round: u64, service: KeyService, one: Kept) -> Result<(), String> {
        let mut stopped = false;
        let done = self.change(|all| {
            // (Under the lock, and so before or after a press of Cancel.)
            let removed = lock(&self.removed).get(&service).copied();
            stopped = !self.is_on(round) || removed.is_some_and(|at| at >= round);
            if !stopped {
                all.insert(service, one);
            }
        });
        match done {
            _ if stopped => Err(STOPPED.into()),
            Ok(()) => Ok(()),
            Err(err) => {
                tracing::warn!(%err, "a key wasn't saved");
                Err("The key couldn't be saved on this computer.".into())
            }
        }
    }

    async fn check_key(&self, service: KeyService, key: &SecretString) -> Found {
        let bearer = || SecretString::new(format!("Bearer {}", key.expose()));
        let (address, headers) = match service {
            KeyService::OpenRouter => (
                "https://openrouter.ai/api/v1/key",
                vec![("authorization", bearer())],
            ),
            KeyService::Anthropic => (
                "https://api.anthropic.com/v1/models",
                vec![
                    ("x-api-key", key.clone()),
                    ("anthropic-version", SecretString::new("2023-06-01")),
                ],
            ),
            KeyService::OpenAi => (
                "https://api.openai.com/v1/models",
                vec![("authorization", bearer())],
            ),
            KeyService::Gemini => (
                "https://generativelanguage.googleapis.com/v1beta/models",
                vec![("x-goog-api-key", key.clone())],
            ),
            KeyService::Local => return Found::Problem("A server has an address.".into()),
        };
        let ask = Ask {
            method: "GET",
            address: address.into(),
            headers,
            body: None,
            within: SERVICE_WITHIN,
        };
        let name = name(service);
        let answer = match asks::ask(&self.web, ask).await {
            Ok(answer) => answer,
            Err(NoAnswer::Silence) => {
                return Found::Problem(format!(
                    "Aere couldn't reach {name}. Check your connection and try again."
                ));
            }
            Err(NoAnswer::TooLong) => {
                return Found::Problem(format!("{name} sent an answer Aere couldn't read."));
            }
        };
        let says_invalid = || {
            let much = answer.body.len().min(LONGEST_REASON);
            let says = String::from_utf8_lossy(&answer.body[..much]).to_lowercase();
            says.contains("api_key_invalid") || says.contains("api key not valid")
        };
        match answer.status {
            200..300 => Found::Works,
            401 => Found::Refused,
            400 | 403 if service == KeyService::Gemini && says_invalid() => Found::Refused,
            403 => Found::Problem(format!(
                "{name} knows this key but didn't let it list models (it may be limited on \
                 purpose). You can save it anyway."
            )),
            429 => Found::Problem(format!("{name} is busy right now. Try again in a minute.")),
            status => Found::Problem(format!(
                "{name} answered with a problem ({status}). Try again later."
            )),
        }
    }

    /// Ask the server at `address` for its models, as Ollama lists them
    /// first, then as OpenAI does.
    async fn check_server(&self, address: &Url, key: Option<&SecretString>) -> Found {
        if key.is_some() && !may_carry_key(address) {
            return Found::Problem(
                "Aere sends a key only over https or to this computer. Use an https address, or \
                 leave the key out."
                    .into(),
            );
        }
        let base = written(address);
        let lists: &[_] = match base.ends_with("/v1") {
            true => &[("/models", "data")],
            false => &[("/api/tags", "models"), ("/v1/models", "data")],
        };
        let mut answered = false;
        for (path, field) in lists {
            let bearer = |key: &SecretString| {
                let bearer = SecretString::new(format!("Bearer {}", key.expose()));
                ("authorization", bearer)
            };
            let ask = Ask {
                method: "GET",
                address: format!("{base}{path}"),
                headers: key.map(bearer).into_iter().collect(),
                body: None,
                within: SERVER_WITHIN,
            };
            let answer = match asks::ask(&self.web, ask).await {
                Ok(answer) => answer,
                // Nobody listens there: nor at the other.
                Err(NoAnswer::Silence) if !answered => return Found::NotRunning,
                Err(NoAnswer::Silence) => continue,
                Err(NoAnswer::TooLong) => {
                    answered = true;
                    continue;
                }
            };
            answered = true;
            if matches!(answer.status, 401 | 403) {
                return match key {
                    Some(_) => Found::Refused,
                    None => Found::Problem(
                        "That server wants a key. Add its key, then try again.".into(),
                    ),
                };
            }
            let list = answer.is_ok().then(|| answer.json()).flatten();
            let count = list.and_then(|list| Some(list.get(field)?.as_array()?.len()));
            if let Some(count) = count {
                return Found::Models(count.try_into().unwrap_or(u32::MAX));
            }
        }
        match answered {
            true => Found::Problem(
                "Something answered at that address, but not with a list of models.".into(),
            ),
            false => Found::NotRunning,
        }
    }

    /// The servers that answer on this computer now.
    async fn found(&self) -> Vec<LocalServer> {
        let runs = async |server: LocalServer| {
            let address = usual_address(server)?;
            let found = self.check_server(&address, None).await;
            matches!(found, Found::Models(_)).then_some(server)
        };
        let (ollama, lm_studio) =
            tokio::join!(runs(LocalServer::Ollama), runs(LocalServer::LmStudio));
        ollama.into_iter().chain(lm_studio).collect()
    }

    /// `key` was pasted, or typed for a server.
    async fn add(
        &self,
        service: KeyService,
        key: &SecretString,
        anyway: bool,
    ) -> Result<(), (String, bool)> {
        let no = |why: String| (why, false);
        if service == KeyService::Local {
            return Err(no("A server has an address.".into()));
        }
        let round = self.begin();
        let key = SecretString::new(key.expose().trim());
        if let Some(why) = wrong_with(key.expose(), service) {
            return Err(no(why));
        }
        let found = self.check_key(service, &key).await;
        if let Some((why, may_anyway)) = found.why_not(name(service))
            && !(may_anyway && anyway)
        {
            return Err((why, may_anyway));
        }
        let one = Kept {
            key: Some(key),
            check: Some(found.check()),
            ..Kept::default()
        };
        self.keep(round, service, one).map_err(no)
    }

    async fn add_server(
        &self,
        server: LocalServer,
        typed: &str,
        key: Option<&SecretString>,
        anyway: bool,
    ) -> Result<(), (String, bool)> {
        let no = |why: &str| (why.to_owned(), false);
        let round = self.begin();
        let Some(at) = address(typed) else {
            return Err(no(
                "Use an address that starts with http:// or https://, like http://127.0.0.1:11434.",
            ));
        };
        let given = key.map(|key| SecretString::new(key.expose().trim()));
        let given = given.filter(|key| !key.is_empty());
        if let Some(key) = &given {
            if let Some(why) = wrong_with(key.expose(), KeyService::Local) {
                return Err(no(&why));
            }
            if !may_carry_key(&at) {
                return Err(no(
                    "Aere sends a key only over https or to this computer. Use an https address, \
                     or leave the key out.",
                ));
            }
        }
        let key = match given {
            Some(key) => Some(key),
            None => self.key_for(server, &at).map_err(|why| no(&why))?,
        };
        let found = self.check_server(&at, key.as_ref()).await;
        if let Some((why, may_anyway)) = found.why_not("The server")
            && !(may_anyway && anyway)
        {
            return Err((why, may_anyway));
        }
        let one = Kept {
            key,
            server: Some(server),
            address: Some(written(&at)),
            is_connected: false,
            check: Some(found.check()),
        };
        self.keep(round, KeyService::Local, one)
            .map_err(|why| (why, false))
    }

    /// The key that is kept, when only the rest of the address was changed: it goes to no other host than the one it was given for.
    fn key_for(&self, server: LocalServer, at: &Url) -> Result<Option<SecretString>, String> {
        let kept = lock(&self.kept);
        let one = kept.get(&KeyService::Local);
        let Some(one) = one.filter(|one| one.server == Some(server)) else {
            return Ok(None);
        };
        let was = one.address.as_deref().and_then(address);
        match &one.key {
            Some(_) if was.as_ref().map(Url::origin) != Some(at.origin()) => {
                let was = was
                    .as_ref()
                    .and_then(Url::host_str)
                    .unwrap_or("another address");
                Err(format!(
                    "The saved key is for {was}. Type the key for this address, or remove the server first."
                ))
            }
            key => Ok(key.clone()),
        }
    }

    /// Whether the server that was added still answers. One with a key is only asked when the person says so.
    async fn looks_at_server(&self) {
        let is_open = |one: &Kept| one.key.is_none();
        if lock(&self.kept)
            .get(&KeyService::Local)
            .is_some_and(is_open)
        {
            self.check(KeyService::Local).await;
        }
    }

    /// Whether agents get the variable `name` from here.
    pub fn gives(&self, name: &str, has: &HashMap<String, String>) -> bool {
        self.for_opencode(has)
            .iter()
            .any(|(given, _)| given == name)
    }

    /// Look again whether what is kept for `service` works.
    async fn check(&self, service: KeyService) {
        let Some(one) = lock(&self.kept).get(&service).cloned() else {
            return;
        };
        let at = one.address.as_deref().and_then(address);
        let found = match (&at, &one.key) {
            (Some(at), key) => self.check_server(at, key.as_ref()).await,
            (None, Some(key)) => self.check_key(service, key).await,
            (None, None) => return,
        };
        let is_same = |now: &Kept| now.key == one.key && now.address == one.address;
        let changed = self.change(|all| {
            // (Not of one that took its place since.)
            if let Some(now) = all.get_mut(&service).filter(|now| is_same(now)) {
                now.check = Some(found.check());
            }
        });
        if let Err(err) = changed {
            tracing::warn!(%err, "what came of checking a key wasn't saved");
        }
    }

    /// What OpenCode gets of them, where `has` is what it is started with
    /// without them.
    pub fn for_opencode(&self, has: &HashMap<String, String>) -> Vec<(String, String)> {
        let is_set = |name: &str| has.get(name).is_some_and(|value| !value.trim().is_empty());
        let kept = lock(&self.kept);
        let mut gets = Vec::new();
        for (&service, one) in kept.iter() {
            let names = variables(service);
            if let (Some(name), Some(key)) = (names.first(), &one.key)
                && !names.iter().any(|name| is_set(name))
            {
                gets.push(((*name).to_owned(), key.expose().to_owned()));
            }
        }
        // What stands in that variable counts more than the person's files.
        let local = kept.get(&KeyService::Local);
        let at = local.and_then(|one| address(one.address.as_deref()?));
        if let (Some(one), Some(at)) = (local, at)
            && !is_set(CONFIG)
            && !is_set(CONFIG_FILE)
            && let Some(config) = config(&at, one.key.is_some())
        {
            gets.push((CONFIG.into(), config));
            if let Some(key) = &one.key {
                gets.push((SERVER_KEY.into(), key.expose().to_owned()));
            }
        }
        gets
    }
}

/// What OpenCode is told of the server at `at`. `None`: it finds that one by
/// itself.
fn config(at: &Url, has_key: bool) -> Option<String> {
    // It knows two by name. Any other speaks as Ollama does, too.
    let (id, server) = match at.port() == usual_port(LocalServer::LmStudio) {
        true => ("lmstudio", LocalServer::LmStudio),
        false => ("ollama", LocalServer::Ollama),
    };
    let path = at.path().trim_end_matches('/');
    let is_usual = at.scheme() == "http" && is_here(at) && at.port() == usual_port(server);
    if is_usual && matches!(path, "" | "/v1") && !has_key {
        return None;
    }
    let mut base = written(at);
    if !base.ends_with("/v1") {
        base.push_str("/v1");
    }
    let mut provider = serde_json::json!({ "settings": { "baseURL": base } });
    if has_key {
        provider["env"] = serde_json::json!([SERVER_KEY]);
    }
    Some(serde_json::json!({ "providers": { id: provider } }).to_string())
}

/// `sk-ant-…a1b2`. Of a short key not even its end.
fn masked(service: KeyService, key: Option<&SecretString>) -> String {
    let key = key.map(SecretString::expose).unwrap_or_default();
    let end = match key.is_ascii() && key.len() >= SHORTEST_KEY {
        true => &key[key.len() - 4..],
        false => "",
    };
    format!("{}…{end}", begins(service))
}

/// Nothing is said of what is in it, also when it makes no sense.
fn read(file: &PathBuf) -> Read {
    let text = match std::fs::read(file) {
        Ok(text) => text,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Read::default(),
        Err(err) => {
            tracing::warn!(%err, "the person's keys can't be read");
            return Read {
                is_closed: true,
                ..Read::default()
            };
        }
    };
    let mut read = Read::default();
    let Ok(whole) = serde_json::from_slice::<serde_json::Map<_, _>>(&text) else {
        tracing::warn!("the file with the person's keys makes no sense");
        return read;
    };
    for (name, one) in whole {
        let service = serde_json::from_value(serde_json::Value::String(name.clone()));
        match (service, serde_json::from_value(one.clone())) {
            (Ok(service), Ok(one)) => drop(read.all.insert(service, one)),
            _ => {
                tracing::warn!("a key in the file isn't one that this version knows");
                read.unknown.insert(name, one);
            }
        }
    }
    read
}

impl Core {
    /// `Request::ServiceKeys`.
    pub(crate) async fn service_keys(&self) -> ServiceKeys {
        let (found, ()) = tokio::join!(self.keys.found(), self.keys.looks_at_server());
        ServiceKeys {
            found,
            kept: self.keys.shown(),
        }
    }

    /// `Request::ChangeKeys`.
    pub(crate) async fn change_keys(self: &Arc<Self>, change: KeyChange) -> CoreResult<Response> {
        let keys = &self.keys;
        let done = match change {
            KeyChange::Key {
                service,
                key,
                anyway,
            } => keys.add(service, &key, anyway).await,
            KeyChange::Address {
                server,
                address,
                key,
                anyway,
            } => {
                keys.add_server(server, &address, key.as_ref(), anyway)
                    .await
            }
            KeyChange::Connect => {
                let answer = match keys.connect().await {
                    Ok(page) => KeyAnswer::Page { page },
                    Err(why) => KeyAnswer::Not {
                        why,
                        may_anyway: false,
                    },
                };
                return Ok(Response::KeysChanged { answer });
            }
            KeyChange::Connected => keys.connected().await.map_err(|why| (why, false)),
            KeyChange::Cancel => {
                // (Under the lock that keeping one takes.)
                let _kept = lock(&keys.kept);
                keys.begin();
                return Ok(Response::Ok);
            }
            KeyChange::Check { service } => {
                keys.check(service).await;
                return Ok(self.keys_are().await);
            }
            KeyChange::Remove { service } => keys
                .remove(service)
                .map_err(|err| {
                    let why = format!("The key couldn't be deleted: {err}.");
                    ErrorBody::new(ErrorCode::Internal, why)
                })
                .map(Ok)?,
        };
        match done {
            Ok(()) => {
                // It is started with them. What is at work ends first.
                let opencode = HarnessId(HarnessId::OPENCODE.into());
                self.forget_agent(&opencode);
                self.rest_all(&opencode).await;
                Ok(self.keys_are().await)
            }
            Err((why, may_anyway)) => Ok(Response::KeysChanged {
                answer: KeyAnswer::Not { why, may_anyway },
            }),
        }
    }

    async fn keys_are(&self) -> Response {
        let keys = self.service_keys().await;
        Response::KeysChanged {
            answer: KeyAnswer::Done { keys },
        }
    }
}

#[cfg(test)]
mod tests;
