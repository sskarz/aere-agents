// Changed for Aere Agents: new here.
//! The accounts OpenCode is signed in to, and signing in to one more.
//!
//! In a terminal that is a list to pick from (`opencode auth login`). Out of
//! sight it goes through OpenCode's own service, the one its desktop app
//! uses: `opencode serve` on this computer alone, behind a password made for
//! this one time, started for a question or a sign-in and ended with it.
//! OpenCode keeps what it is given; the page of its secrets
//! (`GET /api/credential`) is never asked for.

use crate::asks::{self, Ask, Web};
use crate::sign_in;
use loft_harness::modes::line;
use loft_harness::process::{Group, Lines, configure_group};
use loft_protocol::{AccountState, AgentAccount, AgentStep, SecretString, SignInWay};
use serde_json::{Map, Value, json};
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::mpsc;

/// It says where it listens within a second, usually.
const STARTS_WITHIN: Duration = Duration::from_secs(20);
const ANSWERS_WITHIN: Duration = Duration::from_secs(20);
/// It listens before its list is there, which then grows. It is whole once it
/// was the same this often,
const SAME: usize = 3;
/// asked this far apart,
const APART: Duration = Duration::from_millis(250);
/// or taken as it is after this long.
const WHOLE_WITHIN: Duration = Duration::from_secs(10);
/// How often it is asked whether the person is done.
const LOOKS: Duration = Duration::from_secs(1);

const MOST_SERVICES: usize = 2000;
const MOST_ACCOUNTS: usize = 20;
const LONGEST_NAME: usize = 80;
const LONGEST_LABEL: usize = 120;
const LONGEST_REASON: usize = 200;
const LONGEST_PAGE: usize = 4096;

const TOO_OLD: &str =
    "This OpenCode is too old to sign in from Aere. Update OpenCode, then try again.";
const NOT_STARTED: &str = "OpenCode's sign-in didn't start. Try again in a moment.";

/// Those shown first.
const FIRST: [&str; 5] = [OWN, "openai", "github-copilot", "google-ai-plan", "xai"];
/// OpenCode's own account.
const OWN: &str = "opencode";

/// Its service, as long as this is there.
pub(crate) struct Service {
    base: String,
    /// The header that opens it.
    pass: SecretString,
    web: Option<Arc<dyn Web>>,
    reads: tokio::task::JoinHandle<()>,
    _group: Option<Group>,
    // After `_group`: it ends while it still has its number.
    _child: tokio::process::Child,
}

impl Drop for Service {
    fn drop(&mut self) {
        self.reads.abort();
    }
}

impl Service {
    pub async fn start(
        program: &Path,
        env: &HashMap<String, String>,
        web: Option<Arc<dyn Web>>,
    ) -> Result<Self, String> {
        use base64::Engine as _;
        let half = || uuid::Uuid::new_v4().simple().to_string();
        let password = SecretString::new(half() + &half());
        let mut command = tokio::process::Command::new(program);
        configure_group(&mut command);
        crate::in_no_project(command.as_std_mut(), env);
        let mut child = command
            .args(["serve", "--hostname", "127.0.0.1", "--port", "0"])
            .env_clear()
            .envs(env)
            .env_remove("OPENCODE_SERVER_USERNAME")
            // (Whichever it reads: the person's own would shut Aere out.)
            .env("OPENCODE_PASSWORD", password.expose())
            .env("OPENCODE_SERVER_PASSWORD", password.expose())
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|err| {
                tracing::warn!(%err, "OpenCode's service wasn't started");
                NOT_STARTED
            })?;
        let group = child.id().map(Group::of);
        let out = child.stdout.take().ok_or(NOT_STARTED)?;
        let mut lines = Lines::new(out, 64 * 1024);
        let says = async {
            loop {
                match lines.next_line().await {
                    Ok(Some(line)) => {
                        if let Some(port) = port(&line) {
                            return Some(port);
                        }
                    }
                    Err(err) if err.kind() == std::io::ErrorKind::InvalidData => {}
                    Ok(None) | Err(_) => return None,
                }
            }
        };
        let port = tokio::time::timeout(STARTS_WITHIN, says).await;
        let port = port.ok().flatten().ok_or(NOT_STARTED)?;
        // Nobody reads the rest, but it has to go somewhere.
        let reads = tokio::spawn(async move {
            while let Ok(Some(_)) | Err(_) = lines.next_line().await {
                tokio::task::yield_now().await;
            }
        });
        let pass = format!("opencode:{}", password.expose());
        let pass = base64::engine::general_purpose::STANDARD.encode(pass);
        Ok(Self {
            base: format!("http://127.0.0.1:{port}"),
            pass: SecretString::new(format!("Basic {pass}")),
            web,
            reads,
            _group: group,
            _child: child,
        })
    }

    /// What it answers, `Null` when that is nothing. `path` is made of what
    /// it said itself: anything but plain names in it is refused.
    async fn ask(
        &self,
        method: &'static str,
        path: &[&str],
        body: Option<Value>,
    ) -> Result<Value, String> {
        if !path.iter().all(|part| is_plain(part)) {
            return Err("OpenCode's answer made no sense.".into());
        }
        let ask = Ask {
            method,
            address: format!("{}/api/{}", self.base, path.join("/")),
            headers: vec![("authorization", self.pass.clone())],
            body: body.map(|body| SecretString::new(body.to_string())),
            within: ANSWERS_WITHIN,
        };
        let answer = asks::ask(&self.web, ask).await;
        let answer = answer.map_err(|_| "OpenCode's sign-in service didn't answer.")?;
        if answer.status == 204 {
            return Ok(Value::Null);
        }
        // One that doesn't know the question answers with its web page.
        let said = answer.json().ok_or(TOO_OLD)?;
        if matches!(answer.status, 404 | 405) {
            return Err(TOO_OLD.into());
        }
        if !answer.is_ok() {
            let why = said["message"]
                .as_str()
                .map(|why| line(why, LONGEST_REASON));
            let why = why.filter(|why| !why.is_empty());
            let or = || format!("OpenCode answered with a problem ({}).", answer.status);
            return Err(why.unwrap_or_else(or));
        }
        let mut said = said;
        Ok(said.get_mut("data").map(Value::take).unwrap_or_default())
    }

    /// The services it knows, with how each is signed in to and by whom.
    async fn list(&self) -> Result<Vec<Value>, String> {
        let until = Instant::now() + WHOLE_WITHIN;
        let (mut before, mut same) = (Vec::new(), 0);
        loop {
            let Value::Array(mut list) = self.ask("GET", &["integration"], None).await? else {
                return Err(TOO_OLD.into());
            };
            list.truncate(MOST_SERVICES);
            // One may be there before its ways to sign in are.
            let ids = |one: &Value| {
                let of = |key: &str| one[key].as_array().into_iter().flatten().map(id);
                let ids = std::iter::once(id(one))
                    .chain(of("methods"))
                    .chain(of("connections"));
                ids.collect::<Vec<_>>().join(" ")
            };
            let now: Vec<String> = list.iter().map(ids).collect();
            same = if now == before { same + 1 } else { 1 };
            if !now.is_empty() && same >= SAME || Instant::now() >= until {
                return Ok(list);
            }
            before = now;
            tokio::time::sleep(APART).await;
        }
    }

    pub async fn accounts(&self) -> Result<Vec<AgentAccount>, String> {
        let list = self.list().await?;
        if list.is_empty() {
            // It never has none: it isn't done yet.
            return Err("OpenCode didn't say who is signed in.".into());
        }
        Ok(accounts(&list))
    }

    pub async fn sign_out(&self, account: &str) -> Result<(), String> {
        self.ask("DELETE", &["credential", account], None).await?;
        Ok(())
    }

    /// Sign in with what the person picks. `failed`: the ways that led
    /// nowhere before, for which another is offered. `from_afar`: only with
    /// what ends on another device than this one, too.
    pub async fn sign_in(
        &self,
        from_afar: bool,
        mut picks: mpsc::Receiver<String>,
        mut codes: mpsc::Receiver<SecretString>,
        failed: &Mutex<HashSet<String>>,
        say: impl Fn(AgentStep),
    ) -> Result<(), String> {
        let list = self.list().await?;
        let offers = match from_afar {
            true => offers_afar(&list),
            false => offers(&list, &crate::lock(failed)),
        };
        if from_afar && offers.is_empty() {
            return Err("None of OpenCode\u{2019}s accounts can be signed in from here.".into());
        }
        if offers.is_empty() {
            return Err(
                "OpenCode didn't offer any accounts to sign in to. Keys go under Your own keys."
                    .into(),
            );
        }
        let ways = offers.iter().map(|one| one.way.clone()).collect();
        let only = (offers.first()).filter(|_| from_afar && offers.len() == 1);
        if only.is_none() {
            say(AgentStep::Choosing { ways });
        }
        let offer = loop {
            if let Some(only) = only {
                break only;
            }
            let picked = picks.recv().await.ok_or("It was stopped.")?;
            if let Some(offer) = offers.iter().find(|one| one.way.id == picked) {
                break offer;
            }
        };
        say(signing_in(None, None, false));
        let path = ["integration", offer.service, "connect", "oauth"];
        let mut body = json!({ "methodID": offer.method });
        if !offer.answer.is_empty() {
            body["answer"] = Value::Object(offer.answer.clone());
        }
        let begun = self.ask("POST", &path, Some(body)).await?;
        let attempt = begun["attemptID"].as_str().filter(|id| is_plain(id));
        let page = begun["url"].as_str().filter(|page| is_page(page));
        let (Some(attempt), Some(page)) = (attempt, page) else {
            return Err("OpenCode didn't give a sign-in address.".into());
        };
        let words = begun["instructions"].as_str().unwrap_or_default();
        let code = sign_in::code(&(line(words, 300) + "\n"));
        let takes_code = begun["mode"] == "code" || begun["paste"] == true;
        if from_afar && !takes_code && code.is_none() {
            return Err("This account can only be signed in on that computer itself.".into());
        }
        say(signing_in(Some(page.to_owned()), code, takes_code));

        let path = ["integration", offer.service, "connect", "oauth", attempt];
        let mut looks = tokio::time::interval(LOOKS);
        looks.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            tokio::select! {
                Some(code) = codes.recv() => {
                    let complete: Vec<&str> = path.iter().copied().chain(["complete"]).collect();
                    let body = json!({ "code": code.expose() });
                    self.ask("POST", &complete, Some(body)).await?;
                }
                _ = looks.tick() => {
                    let said = self.ask("GET", &path, None).await?;
                    match said["status"].as_str() {
                        Some("complete") => return Ok(()),
                        Some("expired") => return Err("The page expired. Try again.".into()),
                        Some("failed") => {
                            crate::lock(failed).insert(offer.way.id.clone());
                            let why = line(said["message"].as_str().unwrap_or_default(), LONGEST_REASON);
                            let why = why.trim_end_matches('.');
                            let or = "OpenCode didn't say why";
                            return Err(format!("{}.", if why.is_empty() { or } else { why }));
                        }
                        _ => {}
                    }
                }
            }
        }
    }
}

fn signing_in(page: Option<String>, code: Option<String>, takes_code: bool) -> AgentStep {
    AgentStep::SigningIn {
        page,
        code,
        takes_code,
    }
}

/// The port in `… server listening on http://127.0.0.1:4096`.
fn port(line: &str) -> Option<u16> {
    let (_, at) = line.split_once("listening on http://127.0.0.1:")?;
    let digits = at.split(|c: char| !c.is_ascii_digit()).next()?;
    digits.parse().ok().filter(|port| *port > 0)
}

fn id(one: &Value) -> &str {
    one["id"].as_str().unwrap_or_default()
}

/// Whether it can stand in an address as it is.
fn is_plain(part: &str) -> bool {
    (1..=200).contains(&part.len())
        && !part.bytes().all(|b| b == b'.')
        && part
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

fn is_page(page: &str) -> bool {
    let is_web = |url: url::Url| matches!(url.scheme(), "http" | "https") && url.has_host();
    page.len() <= LONGEST_PAGE && url::Url::parse(page).is_ok_and(is_web)
}

fn name(service: &Value) -> String {
    let name = line(service["name"].as_str().unwrap_or_default(), LONGEST_NAME);
    if name.is_empty() {
        return line(id(service), LONGEST_NAME);
    }
    name
}

/// Those the person knows best first, then by name.
fn in_order<'a>(list: &'a [Value]) -> Vec<&'a Value> {
    let mut list: Vec<&'a Value> = list.iter().collect();
    list.sort_by_cached_key(|one| {
        let place = FIRST.iter().position(|first| *first == id(one));
        (place.unwrap_or(FIRST.len()), name(one).to_lowercase())
    });
    list
}

/// Who is signed in to it. Not its keys, nor what is in the environment.
fn sign_ins(service: &Value) -> impl Iterator<Item = &Value> {
    let connections = service["connections"].as_array().into_iter().flatten();
    connections.filter(|one| one["type"] == "credential" && one["method"] == "oauth")
}

fn has_ended(sign_in: &Value) -> bool {
    sign_in["status"]["status"] == "needs_auth"
}

fn accounts(list: &[Value]) -> Vec<AgentAccount> {
    let of = |service: &Value| {
        let name = name(service);
        let sign_ins = sign_ins(service).filter(|one| is_plain(id(one)));
        let accounts = sign_ins.take(MOST_ACCOUNTS).map(|one| {
            let label = line(one["label"].as_str().unwrap_or_default(), LONGEST_LABEL);
            AgentAccount {
                id: id(one).to_owned(),
                name: name.clone(),
                // (OpenCode's own word where it doesn't know.)
                label: Some(label).filter(|label| !label.is_empty() && label != "default"),
                state: match has_ended(one) {
                    true => AccountState::Ended,
                    false => AccountState::SignedIn,
                },
            }
        });
        accounts.collect::<Vec<_>>()
    };
    in_order(list).into_iter().flat_map(of).collect()
}

/// A way to sign in, and what OpenCode is asked for it.
struct Offer<'a> {
    way: SignInWay,
    service: &'a str,
    method: &'a str,
    answer: Map<String, Value>,
}

/// One for each service: its first that isn't an old one, unless that failed.
fn offers<'a>(list: &'a [Value], failed: &HashSet<String>) -> Vec<Offer<'a>> {
    let offer = |service: &'a Value| {
        let methods = service["methods"].as_array()?.iter();
        let methods = methods.filter(|one| one["type"] == "oauth" && is_plain(id(one)));
        let methods: Vec<_> = methods
            .filter_map(|one| Some((one, answer(&one["form"])?)))
            .collect();
        let way = |method: &Value| format!("{}/{}", id(service), id(method));
        let is_old = |method: &Value| {
            let label = method["label"].as_str().unwrap_or_default();
            label.to_lowercase().contains("(legacy)")
        };
        // The best is the least of these.
        let (method, answer) = methods
            .into_iter()
            .min_by_key(|(one, _)| (failed.contains(&way(one)), is_old(one)))?;
        let name = name(service);
        let label = line(method["label"].as_str().unwrap_or(&name), LONGEST_NAME);
        let label = match label.to_lowercase().find("(legacy)") {
            // (OpenCode's note to itself. Where lowercase letters are longer
            // the place is another one.)
            Some(at) => match (label.get(..at), label.get(at + "(legacy)".len()..)) {
                (Some(before), Some(after)) => line(&format!("{before}{after}"), LONGEST_NAME),
                _ => label,
            },
            None => label,
        };
        let label = match label.to_lowercase().contains(&name.to_lowercase()) {
            true => label,
            false => format!("{name} · {label}"),
        };
        let mut sign_ins = sign_ins(service).peekable();
        let is_done = sign_ins.peek().is_some() && !sign_ins.all(has_ended);
        Some(Offer {
            way: SignInWay {
                id: way(method),
                label,
                is_done,
                is_first: id(service) == OWN && !is_done,
            },
            service: id(service),
            method: id(method),
            answer,
        })
    };
    let list = in_order(list).into_iter();
    list.filter(|one| is_plain(id(one)))
        .filter_map(offer)
        .collect()
}

/// The ways that give a code for another device, one for each service: of those
/// that were signed in to here, where there are any.
fn offers_afar<'a>(list: &'a [Value]) -> Vec<Offer<'a>> {
    let list = in_order(list).into_iter().filter(|one| is_plain(id(one)));
    let offer = |service: &'a Value| -> Option<(Offer<'a>, bool)> {
        let methods = Value::as_array(&service["methods"])?.iter();
        let ways = methods.filter_map(|one| {
            let label = one["label"].as_str().unwrap_or_default().to_lowercase();
            let ends_afar = label.contains("headless")
                || label.contains("device code")
                || id(service) == "github-copilot";
            let is_way = ends_afar && one["type"] == "oauth" && is_plain(id(one));
            let answer = is_way.then(|| answer(&one["form"])).flatten()?;
            Some((label.contains("legacy"), one, answer))
        });
        let (_, method, answer) = ways.min_by_key(|(is_old, ..)| *is_old)?;
        let way = SignInWay {
            id: format!("{}/{}", id(service), id(method)),
            label: name(service),
            is_done: false,
            is_first: false,
        };
        let offer = Offer {
            way,
            service: id(service),
            method: id(method),
            answer,
        };
        Some((offer, sign_ins(service).next().is_some()))
    };
    let all: Vec<_> = list.filter_map(offer).collect();
    let had = all.iter().any(|(_, was_in)| *was_in);
    let those = all.into_iter().filter(|(_, was_in)| *was_in || !had);
    those.map(|(offer, _)| offer).collect()
}

/// What a way asks beforehand, answered as it suggests. `None`: it wants to
/// know something that only the person does.
fn answer(form: &Value) -> Option<Map<String, Value>> {
    let mut answer = Map::new();
    for field in form.as_array().into_iter().flatten() {
        let Some(key) = field["key"].as_str().filter(|key| !key.is_empty()) else {
            continue;
        };
        let holds = |when: &Value| {
            let (Some(key), Some(value)) = (when["key"].as_str(), when["value"].as_str()) else {
                return true;
            };
            let is_it = answer.get(key).and_then(Value::as_str) == Some(value);
            match when["op"].as_str() {
                Some("eq") => is_it,
                Some("neq") => !is_it,
                _ => true,
            }
        };
        if !field["when"].as_array().into_iter().flatten().all(holds) {
            continue;
        }
        let first = || field["options"].as_array()?.first()?["value"].as_str();
        match field["default"].as_str().or_else(first) {
            Some(value) => drop(answer.insert(key.to_owned(), value.into())),
            None if field["required"] == true => return None,
            None => {}
        }
    }
    Some(answer)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// As OpenCode 2.7.0 answered on 29 December 2026, shortened, and with
    /// accounts nobody has.
    fn list() -> Vec<Value> {
        let list = json!([
            {"id": "zed", "name": "Zed", "methods": [
                {"id": "z", "type": "oauth", "label": "Zed account", "form": [
                    {"key": "team", "required": true}
                ]}
            ], "connections": []},
            {"id": "github-copilot", "name": "GitHub Copilot", "methods": [
                {"id": "device", "type": "oauth", "label": "Login with GitHub Copilot", "form": [
                    {"key": "kind", "options": [{"value": "github.com"}, {"value": "enterprise"}]},
                    {"key": "address", "required": true, "when": [
                        {"key": "kind", "op": "eq", "value": "enterprise"}
                    ]}
                ]}
            ], "connections": [
                {"id": "cred_3", "type": "credential", "method": "oauth", "label": "default",
                 "status": {"status": "needs_auth"}}
            ]},
            {"id": "openai", "name": "OpenAI", "methods": [
                {"id": "old", "type": "oauth", "label": "ChatGPT Pro/Plus (legacy)"},
                {"id": "browser", "type": "oauth", "label": "Sign in with ChatGPT"},
                {"id": "key", "type": "key", "label": "API key"}
            ], "connections": [
                {"id": "cred_1", "type": "credential", "method": "oauth", "label": "ada@example.com"},
                {"id": "cred_2", "type": "credential", "method": "key", "label": "a key"},
                {"id": "../x", "type": "credential", "method": "oauth", "label": "no"},
                {"id": "OPENAI_API_KEY", "type": "env"}
            ]},
            {"id": "anthropic", "name": "Anthropic", "methods": [
                {"id": "key", "type": "key", "label": "API key"}
            ], "connections": []},
            {"id": "opencode", "name": "OpenCode", "methods": [
                {"id": "console", "type": "oauth", "label": "OpenCode account"}
            ], "connections": []}
        ]);
        let Value::Array(list) = list else {
            unreachable!()
        };
        list
    }

    fn ways(failed: &[&str]) -> Vec<(String, String, bool, bool)> {
        let failed = failed.iter().map(|way| (*way).to_owned()).collect();
        let list = list();
        let offers = offers(&list, &failed);
        let ways = offers.into_iter().map(|one| one.way);
        ways.map(|way| (way.id, way.label, way.is_done, way.is_first))
            .collect()
    }

    #[test]
    fn each_service_has_one_way_in_the_order_people_know_them() {
        let is =
            |id: &str, label: &str, done, first| (id.to_owned(), label.to_owned(), done, first);
        let own = is("opencode/console", "OpenCode account", false, true);
        // Its sign-in has ended: it is as if there were none.
        let github = is(
            "github-copilot/device",
            "Login with GitHub Copilot",
            false,
            false,
        );
        let openai = is(
            "openai/browser",
            "OpenAI · Sign in with ChatGPT",
            true,
            false,
        );
        assert_eq!(ways(&[]), [own.clone(), openai, github.clone()]);
        // What led nowhere isn't offered again while there is another.
        let old = is("openai/old", "OpenAI · ChatGPT Pro/Plus", true, false);
        assert_eq!(ways(&["openai/browser"]), [own, old, github]);
        let both = ways(&["openai/browser", "openai/old"]);
        assert_eq!(both[1].0, "openai/browser");
    }

    #[test]
    fn a_form_is_answered_as_it_suggests() {
        let list = list();
        let failed = HashSet::new();
        let offers = offers(&list, &failed);
        let github = offers.iter().find(|one| one.service == "github-copilot");
        let answer = Value::Object(github.unwrap().answer.clone());
        assert_eq!(answer, json!({"kind": "github.com"}));
        assert_eq!(
            super::answer(&json!([{"key": "a", "required": true}])),
            None
        );
        let fields = json!([
            {"key": "a", "default": "1", "options": [{"value": "2"}]},
            {"key": "b", "default": "3", "when": [{"key": "a", "op": "neq", "value": "1"}]},
            {"key": "c"}
        ]);
        let answer = super::answer(&fields).map(Value::Object);
        assert_eq!(answer, Some(json!({"a": "1"})));
    }

    #[test]
    fn only_sign_ins_are_accounts() {
        let accounts = accounts(&list());
        let is = |id: &str, name: &str, label: Option<&str>, state| AgentAccount {
            id: id.into(),
            name: name.into(),
            label: label.map(str::to_owned),
            state,
        };
        let all = [
            is(
                "cred_1",
                "OpenAI",
                Some("ada@example.com"),
                AccountState::SignedIn,
            ),
            is("cred_3", "GitHub Copilot", None, AccountState::Ended),
        ];
        assert_eq!(accounts, all);
    }

    #[test]
    fn it_is_only_asked_on_this_computer_and_by_plain_names() {
        assert_eq!(
            port("opencode server listening on http://127.0.0.1:4096"),
            Some(4096)
        );
        for line in [
            "server listening on http://127.0.0.1:0",
            "server listening on http://127.0.0.1:99999",
            "server listening on http://0.0.0.0:4096",
            "server listening on http://127.0.0.1.example:4096",
            "listening",
        ] {
            assert_eq!(port(line), None, "{line}");
        }
        for name in ["", ".", "..", "a/b", "a?b", "a b", "é", "%2e"] {
            assert!(!is_plain(name), "{name}");
        }
        assert!(is_plain("cred_01.a-B"));
        for page in ["file:///etc/passwd", "javascript:1", "x", "https://"] {
            assert!(!is_page(page), "{page}");
        }
        assert!(is_page("https://auth.example/x?y=1"));
    }

    #[test]
    fn what_it_says_is_one_line() {
        assert_eq!(line(" a\n\tb  c ", 80), "a b c");
        assert_eq!(line(&"é".repeat(300), 80).chars().count(), 80);
    }
}
