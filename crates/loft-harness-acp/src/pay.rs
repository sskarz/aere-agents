// Changed for Aere Agents: new here.
//! What pays for each model, and how much of OpenCode's Go plan is used.
//!
//! OpenCode has models of several companies, each paid its own way. Whom one
//! comes from is the start of its id (`opencode-go/glm-5.3`), and of a
//! provider's connections the first is the one OpenCode uses: what it keeps,
//! then the environment. It lists them without any secret; what else stands
//! beside a price is never kept.
//!
//! How much of the Go plan is used, its service asks OpenCode's website, with
//! the sign-in it keeps itself. Nothing of that sign-in comes here.

use aere_limits::opencode::GO;
use anyhow::{Context as _, Result, anyhow};
use loft_harness::process::{Asked, text_lines};
use loft_protocol::{ModelInfo, Pay};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use std::collections::HashMap;
use std::io::Read as _;
use std::path::PathBuf;
use std::process::{ChildStdout, Stdio};
use std::time::{Duration, Instant};

const SERVE: [&str; 6] = ["serve", "--stdio", "--hostname", "127.0.0.1", "--port", "0"];
/// So that a project's settings in a folder above don't count: a plugin
/// they name would run.
const NO_PROJECT: [(&str, &str); 2] = [
    ("OPENCODE_DISABLE_PROJECT_CONFIG", "1"),
    ("OPENCODE_CONFIG_PROJECT_DISABLE", "1"),
];
/// Where its service takes the password from, by its version.
const PASSWORDS: [&str; 2] = ["OPENCODE_PASSWORD", "OPENCODE_SERVER_PASSWORD"];

/// OpenCode's own, besides the Go plan: a balance.
const OWN: &str = "opencode";
/// How long OpenCode may take over everything it is asked.
const WAIT: Duration = Duration::from_secs(20);
/// The most it may say to one question: its models are 600 KB.
const MAX_SAID: u64 = 16 * 1024 * 1024;
/// More providers and models than anybody has.
const MOST: usize = 20_000;

/// The plan Antigravity says a session runs on ("Google AI Pro").
pub(crate) fn antigravity(session: &serde_json::Value) -> Option<Pay> {
    let tier = session.pointer("/_meta/antigravity/tier/name")?.as_str()?;
    let name = tier.strip_prefix("Google ").unwrap_or(tier);
    Pay::new(loft_protocol::PayKind::Plan, name)
}

/// How OpenCode gets to a provider's models.
#[derive(Debug, Clone, PartialEq)]
enum Connection {
    /// A key in this environment variable.
    Env(String),
    /// A key it keeps.
    Key,
    /// A sign-in it keeps.
    Account,
}

/// What OpenCode says of its providers and prices.
#[derive(Debug)]
pub(crate) struct OpenCode {
    /// By a provider's id, or its name.
    connections: HashMap<String, Connection>,
    /// By a model's whole id: whether it costs nothing.
    is_free: HashMap<String, bool>,
    /// It lists its providers by their names only, as OpenCode 1 does.
    by_name: bool,
}

#[derive(Deserialize)]
struct Provider {
    id: String,
    #[serde(default)]
    connections: Vec<Said>,
}

#[derive(Deserialize)]
struct Said {
    #[serde(rename = "type")]
    kind: String,
    method: Option<String>,
    name: Option<String>,
}

#[derive(Deserialize)]
struct Priced {
    #[serde(default)]
    data: Vec<Price>,
}

#[derive(Deserialize)]
struct Price {
    id: String,
    #[serde(rename = "providerID")]
    provider: String,
    #[serde(default)]
    cost: Vec<Cost>,
}

#[derive(Deserialize)]
struct Cost {
    input: Option<f64>,
    output: Option<f64>,
}

impl OpenCode {
    /// Ask it. Blocking: about a second. Its service can say more, as long as
    /// it is there.
    pub(crate) fn ask(
        binary: PathBuf,
        env: &HashMap<String, String>,
    ) -> Result<(Self, Option<Running>)> {
        let ask = Ask::new(binary, env);
        if ask.is_first_line()? {
            return Ok((Self::first_line(&ask)?, None));
        }
        let (service, providers) = Running::start(ask)?;
        let priced = service.json(&["api", "GET", "/api/model"]);
        let models = priced.map_or_else(|_| Vec::new(), |priced: Priced| priced.data);
        Ok((Self::of(providers, models), Some(service)))
    }

    /// OpenCode 1: two commands that print for people.
    fn first_line(ask: &Ask) -> Result<Self> {
        let (connections, is_free) = std::thread::scope(|s| {
            let prices = s.spawn(|| ask.text(&["models", "--verbose"], |l| prices(l)));
            let connections = ask.text(&["providers", "list"], |l| connections(l));
            (connections, prices.join())
        });
        Ok(Self {
            connections: connections?,
            is_free: is_free.ok().and_then(Result::ok).unwrap_or_default(),
            by_name: true,
        })
    }

    fn of(providers: Vec<Provider>, models: Vec<Price>) -> Self {
        let first = |provider: Provider| {
            let said = provider.connections.into_iter().next()?;
            let connection = match (&*said.kind, said.method.as_deref()) {
                ("env", _) => Connection::Env(said.name.unwrap_or_default()),
                ("credential", Some("key")) => Connection::Key,
                ("credential", Some("oauth")) => Connection::Account,
                _ => return None,
            };
            Some((provider.id, connection))
        };
        let free = |model: Price| {
            let is_free = is_free(&model.cost)?;
            Some((format!("{}/{}", model.provider, model.id), is_free))
        };
        Self {
            connections: providers.into_iter().take(MOST).filter_map(first).collect(),
            is_free: models.into_iter().take(MOST).filter_map(free).collect(),
            by_name: false,
        }
    }

    /// Put what pays on each of `models`.
    pub(crate) fn say(&self, models: &mut [ModelInfo]) {
        for model in models {
            model.pay = self.pay(&model.id, model.group.as_deref());
        }
    }

    /// `name`: the provider's.
    fn pay(&self, model: &str, name: Option<&str>) -> Option<Pay> {
        let (provider, _) = model.split_once('/')?;
        if provider == GO {
            return Some(Pay::named_plan("Go plan"));
        }
        let free = self.is_free.get(model).copied();
        if provider == OWN {
            // Some cost nothing: without a price it isn't known. Its key and
            // its account are both charged to the same balance.
            return free.map(|free| {
                if free {
                    Pay::free()
                } else {
                    Pay::balance("Balance")
                }
            });
        }
        // (Others say 0 for what a plan covers.)
        if provider == "openrouter" && free == Some(true) {
            return Some(Pay::free());
        }
        let listed_as = if self.by_name { name? } else { provider };
        let connection = self.connections.get(listed_as);
        match connection {
            Some(Connection::Env(name)) => Some(Pay::api_key().from_shell(name)),
            Some(Connection::Key) => Some(Pay::api_key().saved_in("OpenCode")),
            Some(Connection::Account) => Some(match provider {
                "openai" => Pay::named_plan("ChatGPT plan"),
                "github-copilot" => Pay::named_plan("Copilot plan"),
                "google-ai-plan" => Pay::named_plan("Google AI plan"),
                "xai" => Pay::named_plan("SuperGrok plan"),
                _ => Pay::balance("Account"),
            }),
            // They run on a computer of the person's.
            None if matches!(provider, "ollama" | "lmstudio") => Some(Pay::local()),
            None => None,
        }
    }
}

/// How much of the Go plan is used. `None`: OpenCode 1 doesn't say it.
/// Blocking: about a second.
pub(crate) fn go_plan(
    binary: PathBuf,
    env: &HashMap<String, String>,
) -> Result<Option<serde_json::Value>> {
    let ask = Ask::new(binary, env);
    if ask.is_first_line()? {
        return Ok(None);
    }
    Running::start(ask)?.0.go_plan().map(Some)
}

/// OpenCode 2's service, started for a few questions. It listens on this
/// computer only, wants a password, and ends with this.
pub(crate) struct Running {
    ask: Ask,
    url: String,
    /// It keeps a key of the Go plan, or a sign-in of its own.
    keeps_sign_in: bool,
    _service: Service,
}

impl Running {
    /// With its providers: it knows its models and accounts once it has
    /// listed these.
    fn start(mut ask: Ask) -> Result<(Self, Vec<Provider>)> {
        ask.password = Some(uuid::Uuid::new_v4().to_string());
        let mut service = Service(ask.start(&SERVE, Stdio::piped())?);
        let said = service.0.stdout.take().context("stdout")?;
        let at = ask.wait(said, |said| text_lines(said.take(4096)).next())?;
        let mut this = Self {
            ask,
            url: at.and_then(|line| address(&line)).context("no address")?,
            keeps_sign_in: false,
            _service: service,
        };
        let providers: Vec<Provider> = this.json(&["auth", "list", "--format", "json"])?;
        // (Another key of its own, or one in the environment, may be for its
        // other models.)
        let keeps = |of: &Provider, one: &Said| {
            let is_sign_in = one.method.as_deref().is_some_and(|by| by != "key");
            one.kind == "credential" && (of.id == GO || of.id == OWN && is_sign_in)
        };
        let any = |of: &Provider| of.connections.iter().any(|one| keeps(of, one));
        this.keeps_sign_in = providers.iter().any(any);
        Ok((this, providers))
    }

    fn json<T: DeserializeOwned + Send + 'static>(&self, args: &[&str]) -> Result<T> {
        self.ask.json(&[&["--server", &self.url], args].concat())
    }

    /// How much of the Go plan is used ([`aere_limits::opencode`]).
    #[allow(clippy::disallowed_methods)]
    pub(crate) fn go_plan(mut self) -> Result<serde_json::Value> {
        /// Without `data` it is a mistake: that isn't "no account".
        #[derive(Deserialize)]
        struct Answer {
            #[serde(deserialize_with = "serde_json::Value::deserialize")]
            data: serde_json::Value,
        }
        // Its website may be slow, whatever was asked before.
        self.ask.until = Instant::now() + WAIT;
        let answer = self.json(&["api", "GET", "/api/experimental/usage/limits"]);
        // (What it says to programs is nothing for a person.)
        let answer: Answer = answer.map_err(|_| anyhow!("OpenCode can't say its limits now."))?;
        Ok(aere_limits::opencode::report(
            &answer.data,
            self.keeps_sign_in,
        ))
    }
}

/// Where the service says it is. The password only ever goes to this
/// computer.
fn address(line: &str) -> Option<String> {
    #[derive(Deserialize)]
    struct At {
        url: String,
    }
    let At { url } = serde_json::from_str(line).ok()?;
    let port = url
        .trim_end_matches('/')
        .strip_prefix("http://127.0.0.1:")?;
    let port: u16 = port.parse().ok()?;
    Some(format!("http://127.0.0.1:{port}"))
}

/// `None`: no price is given.
fn is_free(costs: &[Cost]) -> Option<bool> {
    let is_zero = |cost: &Cost| Some(cost.input? == 0. && cost.output? == 0.);
    let all: Vec<bool> = costs.iter().map(is_zero).collect::<Option<_>>()?;
    (!all.is_empty()).then(|| all.into_iter().all(|free| free))
}

/// `opencode providers list`: "●  OpenCode Go api" under "Credentials",
/// "●  Anthropic ANTHROPIC_API_KEY" under "Environment". What it keeps
/// stands first and is what it uses.
fn connections(lines: &mut dyn Iterator<Item = String>) -> HashMap<String, Connection> {
    let mut all = HashMap::new();
    let mut in_environment = false;
    for line in lines.take(MOST) {
        let line = without_colors(&line);
        let Some((mark, rest)) = line.trim().split_once(char::is_whitespace) else {
            continue;
        };
        let rest = rest.trim();
        match mark {
            "┌" | "T" => in_environment = rest.starts_with("Environment"),
            "●" | "•" => {
                let Some((name, how)) = rest.rsplit_once(char::is_whitespace) else {
                    continue;
                };
                let connection = match how {
                    _ if in_environment => Connection::Env(how.to_owned()),
                    "api" => Connection::Key,
                    "oauth" => Connection::Account,
                    _ => continue,
                };
                all.entry(name.trim().to_owned()).or_insert(connection);
            }
            _ => {}
        }
    }
    all
}

fn without_colors(line: &str) -> String {
    let mut parts = line.split("\u{1b}[");
    let mut plain = parts.next().unwrap_or_default().to_owned();
    for part in parts {
        let end = part.find(|c: char| c.is_ascii_alphabetic());
        plain.push_str(end.map_or("", |end| &part[end + 1..]));
    }
    plain
}

/// `opencode models --verbose`: each model's id on a line of its own, and
/// what it is as indented JSON. Only the price is taken from that, line by
/// line; what else stands there is let go as it is read.
fn prices(lines: &mut dyn Iterator<Item = String>) -> HashMap<String, bool> {
    let number = |line: &str, name: &str| -> Option<f64> {
        let value = line.strip_prefix(name)?.trim_end_matches(',');
        value.parse().ok()
    };
    let mut all = HashMap::new();
    let mut model = String::new();
    let mut cost = None;
    for line in lines {
        if !line.starts_with([' ', '{', '}']) && line.contains('/') {
            if all.len() >= MOST {
                break;
            }
            model = line;
        } else if line == "  \"cost\": {" {
            cost = Some(Cost {
                input: None,
                output: None,
            });
        } else if line.starts_with("  }") {
            if let Some(free) = cost.take().and_then(|cost| is_free(&[cost])) {
                all.insert(std::mem::take(&mut model), free);
            }
        } else if let Some(cost) = &mut cost {
            cost.input = cost.input.or(number(&line, "    \"input\": "));
            cost.output = cost.output.or(number(&line, "    \"output\": "));
        }
    }
    all
}

/// OpenCode's service, which ends with its input. If it doesn't, it is ended.
struct Service(Asked);

impl Drop for Service {
    fn drop(&mut self) {
        self.0.stdin.take();
        for _ in 0..20 {
            if self.0.try_wait().ok().flatten().is_some() {
                return;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }
}

/// Questions to OpenCode, all of them answered before `until`.
struct Ask {
    binary: PathBuf,
    env: HashMap<String, String>,
    /// Of the service it is asked with.
    password: Option<String>,
    until: Instant,
}

// Runs a CLI: never in a browser, so std's clock is fine here.
#[allow(clippy::disallowed_methods)]
impl Ask {
    fn new(binary: PathBuf, env: &HashMap<String, String>) -> Self {
        Self {
            binary,
            env: env.clone(),
            password: None,
            until: Instant::now() + WAIT,
        }
    }

    /// Whether it is OpenCode 1.
    fn is_first_line(&self) -> Result<bool> {
        let version = self.text(&["--version"], |lines| lines.next())?;
        // "1.19.6", "opencode v2.7.0"
        let version = version.as_deref().unwrap_or_default();
        let major = version.rsplit([' ', 'v']).next().unwrap_or_default();
        Ok(major.starts_with("1."))
    }

    fn start(&self, args: &[&str], stdin: Stdio) -> Result<Asked> {
        let mut cmd = std::process::Command::new(&self.binary);
        cmd.args(args)
            .current_dir(loft_config::ask_dir()?)
            .env_clear()
            .envs(&self.env)
            .envs(NO_PROJECT)
            .envs(
                (self.password.iter()).flat_map(|word| PASSWORDS.map(|name| (name, word.clone()))),
            )
            .stdin(stdin)
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        Asked::spawn(&mut cmd).with_context(|| format!("spawn {}", self.binary.display()))
    }

    /// What `read` makes of `said`, on a thread of its own: one that is
    /// stuck can't hang us.
    fn wait<T: Send + 'static>(
        &self,
        said: ChildStdout,
        read: impl FnOnce(ChildStdout) -> T + Send + 'static,
    ) -> Result<T> {
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _ = tx.send(read(said));
        });
        let left = self.until.saturating_duration_since(Instant::now());
        rx.recv_timeout(left).context("OpenCode didn't answer")
    }

    fn text<T: Send + 'static>(
        &self,
        args: &[&str],
        read: impl FnOnce(&mut dyn Iterator<Item = String>) -> T + Send + 'static,
    ) -> Result<T> {
        let mut child = self.start(args, Stdio::null())?;
        let said = child.stdout.take().context("stdout")?;
        self.wait(said, |said| read(&mut text_lines(said.take(MAX_SAID))))
    }

    /// What isn't asked for isn't kept, nor said when it can't be read.
    fn json<T: DeserializeOwned + Send + 'static>(&self, args: &[&str]) -> Result<T> {
        let mut child = self.start(args, Stdio::null())?;
        let said = child.stdout.take().context("stdout")?;
        self.wait(said, |said| {
            serde_json::from_reader(std::io::BufReader::new(said.take(MAX_SAID))).ok()
        })?
        .context("OpenCode's answer can't be read")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn name(pay: Option<Pay>) -> String {
        pay.map_or_else(|| "-".to_owned(), |pay| pay.lines().join(", "))
    }

    /// As OpenCode 2.7.0 answers `auth list --format json` and
    /// `/api/model`, with made-up accounts.
    #[test]
    fn who_a_model_comes_from_says_what_pays() {
        let env = |name: &str| json!({"type": "env", "name": name});
        let kept = |method: &str| json!({"type": "credential", "id": "cred_1", "label": "sk-made-up", "method": method});
        let providers = json!([
            {"id": "opencode", "name": "OpenCode", "connections": [kept("oauth")]},
            {"id": "anthropic", "name": "Anthropic", "connections": [env("ANTHROPIC_API_KEY")]},
            {"id": "openrouter", "name": "OpenRouter", "connections": [env("OPENROUTER_API_KEY")]},
            // The first is the one it uses.
            {"id": "openai", "name": "OpenAI", "connections": [kept("oauth"), env("OPENAI_API_KEY")]},
            {"id": "google", "name": "Google", "connections": [kept("key"), env("GEMINI_API_KEY")]},
            {"id": "digitalocean", "name": "DigitalOcean", "connections": [kept("oauth")]},
            {"id": "mistral", "name": "Mistral", "connections": []},
        ]);
        let cost = |provider: &str, id: &str, input: f64, output: f64| {
            json!({"providerID": provider, "id": id, "headers": {"x": "not kept"},
                "cost": [{"input": input, "output": output, "cache": {"read": 0, "write": 0}}]})
        };
        let models = json!({"data": [
            cost("opencode", "pickle", 0., 0.), cost("opencode", "big", 0.1, 2.),
            {"providerID": "opencode", "id": "unknown", "cost": []},
            cost("openrouter", "a/b:free", 0., 0.), cost("digitalocean", "llama", 0., 0.),
        ]});
        let priced: Priced = serde_json::from_value(models).unwrap();
        let said = OpenCode::of(serde_json::from_value(providers).unwrap(), priced.data);
        for (model, pays) in [
            ("opencode-go/glm-5.3", "Go plan"),
            ("opencode/big", "Balance"),
            ("opencode/pickle", "Free"),
            ("opencode/unknown", "-"),
            ("openrouter/a/b:free", "Free"),
            (
                "openrouter/x",
                "API key, From your shell (OPENROUTER_API_KEY)",
            ),
            (
                "anthropic/opus",
                "API key, From your shell (ANTHROPIC_API_KEY)",
            ),
            ("openai/gpt", "ChatGPT plan"),
            ("google/gemini", "API key, Saved in OpenCode"),
            // It says 0 for what it charges elsewhere.
            ("digitalocean/llama", "Account"),
            ("ollama/qwen", "Local"),
            ("mistral/large", "-"),
            ("no-provider", "-"),
        ] {
            assert_eq!(name(said.pay(model, None)), pays, "{model}");
        }
    }

    /// As OpenCode 1.19.6 prints, with made-up accounts.
    #[test]
    fn the_first_opencode_says_it_for_people() {
        let list = "\u{250c}  Credentials \u{1b}[90m~/.local/share/opencode/auth.json\n\
            \u{2502}\n\u{25cf}  OpenCode Go \u{1b}[90mapi\n\u{2502}\n\
            \u{25cf}  OpenAI \u{1b}[90moauth\u{1b}[39m\n\u{25cf}  Google \u{1b}[90mapi\n\
            \u{2514}  3 credentials\n\n\u{250c}  Environment\n\u{2502}\n\
            \u{25cf}  Anthropic \u{1b}[90mANTHROPIC_API_KEY\n\
            \u{25cf}  Google \u{1b}[90mGEMINI_API_KEY\n\u{2514}  2 environment variables\n";
        let models = r#"opencode/big-pickle
{
  "id": "big-pickle",
  "headers": {},
  "cost": {
    "input": 0,
    "output": 0,
    "cache": {
      "read": 0,
      "write": 0
    }
  },
  "capabilities": {
    "input": {
      "text": true
    }
  }
}
opencode/claude-opus
{
  "cost": {
    "input": 0.5,
    "output": 25,
    "cache": {
      "read": 0
    }
  }
}
opencode/unknown
{
  "id": "unknown"
}
"#;
        let lines = |text: &str| {
            text.lines()
                .map(str::to_owned)
                .collect::<Vec<_>>()
                .into_iter()
        };
        let said = OpenCode {
            connections: connections(&mut lines(list)),
            is_free: prices(&mut lines(models)),
            by_name: true,
        };
        assert_eq!(said.is_free.len(), 2);
        for (model, from, pays) in [
            ("opencode-go/glm", "OpenCode Go", "Go plan"),
            ("openai/gpt", "OpenAI", "ChatGPT plan"),
            (
                "anthropic/opus",
                "Anthropic",
                "API key, From your shell (ANTHROPIC_API_KEY)",
            ),
            // What it keeps is used before the environment.
            ("google/gemini", "Google", "API key, Saved in OpenCode"),
            ("opencode/big-pickle", "OpenCode Zen", "Free"),
            ("opencode/claude-opus", "OpenCode Zen", "Balance"),
            ("opencode/unknown", "OpenCode Zen", "-"),
            ("mistral/large", "Mistral", "-"),
        ] {
            assert_eq!(name(said.pay(model, Some(from))), pays, "{model}");
        }
    }

    #[test]
    fn antigravity_says_the_plan() {
        let session = json!({"_meta": {"antigravity": {"tier": {"id": "g1-pro-tier",
            "name": "Google AI Pro"}}}});
        assert_eq!(name(antigravity(&session)), "AI Pro");
        assert_eq!(antigravity(&json!({"sessionId": "S"})), None);
    }

    /// The whole of it, with a stand-in for either OpenCode.
    #[cfg(unix)]
    #[test]
    fn it_is_asked_by_its_version() {
        use loft_harness::Harness as _;
        let first = r#"
case "$1" in
  --version) echo 1.19.6 ;;
  providers) printf '┌  Credentials\n●  Google api\n└\n┌  Environment\n●  Mistral MISTRAL_API_KEY\n└\n' ;;
  models) printf 'opencode/pickle\n{\n  "cost": {\n    "input": 0,\n    "output": 0,\n  }\n}\n' ;;
esac"#;
        let second = r#"
[ "$1" = --version ] && { echo "opencode v2.7.0"; exit; }
[ -n "$OPENCODE_PASSWORD" ] && [ "$OPENCODE_PASSWORD" = "$OPENCODE_SERVER_PASSWORD" ] || exit 9
case "$*" in
  "serve --stdio --hostname 127.0.0.1 --port 0") echo '{"url":"http://127.0.0.1:4242"}'; read -r line ;;
  "--server http://127.0.0.1:4242 auth list --format json")
    echo '[{"id":"google","connections":[{"type":"credential","method":"key"}]},{"id":"mistral","connections":[{"type":"env","name":"MISTRAL_API_KEY"}]}]' ;;
  "--server http://127.0.0.1:4242 api GET /api/model")
    echo '{"data":[{"id":"pickle","providerID":"opencode","cost":[{"input":0,"output":0}]}]}' ;;
esac"#;
        for script in [first, second] {
            let dir = tempfile::tempdir().unwrap();
            let binary = dir.path().join("opencode");
            let only_ours = r#"[ "$OPENCODE_DISABLE_PROJECT_CONFIG$OPENCODE_CONFIG_PROJECT_DISABLE" = 11 ] || exit 9"#;
            let script = format!("#!/bin/sh\n{only_ours}\n{script}\n");
            loft_config::write_program(&binary, script).unwrap();
            let env = [("PATH".into(), "/usr/bin:/bin".into())].into();
            let model = |id: &str, group: &str| ModelInfo {
                id: id.into(),
                group: Some(group.into()),
                ..Default::default()
            };
            let mut models = [
                model("opencode-go/glm", "OpenCode Go"),
                model("google/gemini", "Google"),
                model("mistral/large", "Mistral"),
                model("opencode/pickle", "OpenCode Zen"),
                model("other/x", "Other"),
                // Another one may call itself like that.
                model("odd/x", "google"),
            ];
            let agent = crate::AcpHarness::opencode();
            agent.say_who_pays(&env, Some(binary), &mut models).unwrap();
            let said = models.map(|model| name(model.pay));
            assert_eq!(
                said,
                [
                    "Go plan",
                    "API key, Saved in OpenCode",
                    "API key, From your shell (MISTRAL_API_KEY)",
                    "Free",
                    "-",
                    "-"
                ]
            );
        }
    }

    /// A stand-in for OpenCode 2 that says `data` of its limits, with these
    /// `connections` of its Go plan. It writes down what it is asked.
    #[cfg(unix)]
    fn with_limits(dir: &std::path::Path, version: &str, connections: &str, said: &str) -> PathBuf {
        let binary = dir.join("opencode");
        let log = dir.join("log").display().to_string();
        let script = format!(
            r#"#!/bin/sh
echo "$*" >> '{log}'
case "$*" in
  --version) echo {version} ;;
  serve*) echo '{{"url":"http://127.0.0.1:4242"}}'; read -r line; echo ended >> '{log}' ;;
  *"auth list --format json") echo '[{{"id":"opencode-go","connections":{connections}}}]' ;;
  *"api GET /api/model") echo '{{"data":[]}}' ;;
  *"api GET /api/experimental/usage/limits") echo '{said}' ;;
esac
"#
        );
        loft_config::write_program(&binary, script).unwrap();
        binary
    }

    #[cfg(unix)]
    #[test]
    fn its_service_says_how_much_of_the_go_plan_is_used() {
        use aere_limits::opencode::go_plan as read;
        use loft_harness::Harness as _;
        let agent = crate::AcpHarness::opencode();
        let env: HashMap<_, _> = [("PATH".into(), "/usr/bin:/bin".into())].into();
        let window = r#"{"percent":42,"limited":false,"resetsAt":1798588633000}"#;
        let used = format!(
            r#"{{"location":{{"directory":"/x"}},"data":{{"workspace":{{"id":"org_madeup"}},"go":{{"rolling":{window},"weekly":{window},"monthly":{window}}},"budgets":[]}}}}"#
        );
        let none = r#"{"location":{},"data":null}"#;
        let (kept, shell) = (r#"[{"type":"credential"}]"#, r#"[{"type":"env"}]"#);
        // (has an account, needs one, limits)
        for (connections, said, expected) in [
            (kept, &*used, (true, false, 3)),
            (kept, r#"{"data":{"budgets":[]}}"#, (true, false, 0)),
            (kept, none, (false, true, 0)),
            (shell, none, (false, false, 0)),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let binary = with_limits(dir.path(), "2.7.0", connections, said);
            let apart = agent.plan_limits(&env, Some(binary.clone()));
            let along = agent.say_who_pays(&env, Some(binary.clone()), &mut []);
            let along = along.unwrap().unwrap()();
            for report in [apart.unwrap().unwrap(), along.unwrap()] {
                assert!(!report.to_string().contains("org_madeup"));
                let plan = read(&report).unwrap();
                let is = (plan.has_account, plan.needs_account, plan.windows.len());
                assert_eq!(is, expected);
            }
            // Its service was started once for each, and has ended.
            let log = std::fs::read_to_string(dir.path().join("log")).unwrap();
            let count = |what: &str| log.lines().filter(|l| l.starts_with(what)).count();
            assert_eq!((count("serve"), count("ended")), (2, 2), "{log}");
            assert_eq!(log.matches("/api/model").count(), 1);
        }
        // A mistake isn't "no account": what it said before stands.
        let broken = r#"{"_tag":"ServiceUnavailableError","message":"OpenCode Go usage is unavailable","service":"opencode"}"#;
        for said in [broken, "", "<html>"] {
            let dir = tempfile::tempdir().unwrap();
            let binary = with_limits(dir.path(), "2.7.0", kept, said);
            assert!(agent.plan_limits(&env, Some(binary)).is_err(), "{said}");
        }
        // Whoever only wants to know what pays ends it too.
        let dir = tempfile::tempdir().unwrap();
        let binary = with_limits(dir.path(), "2.7.0", kept, none);
        drop(agent.say_who_pays(&env, Some(binary), &mut []).unwrap());
        let log = std::fs::read_to_string(dir.path().join("log")).unwrap();
        assert!(log.ends_with("ended\n") && !log.contains("limits"), "{log}");
        // OpenCode 1 has no such service.
        let dir = tempfile::tempdir().unwrap();
        let binary = with_limits(dir.path(), "1.19.6", kept, &used);
        assert_eq!(agent.plan_limits(&env, Some(binary)).unwrap(), None);
        let log = std::fs::read_to_string(dir.path().join("log")).unwrap();
        assert_eq!(log, "--version\n");
    }

    #[test]
    fn only_a_go_model_counts_against_the_go_plan() {
        use loft_harness::{Harness as _, SaysPlan};
        let opencode = crate::AcpHarness::opencode();
        assert_eq!(
            opencode.says_plan(Some("opencode-go/glm-5.3")),
            SaysPlan::Apart
        );
        for model in [Some("opencode/glm-5.3"), Some("openai/gpt-6.2"), None] {
            assert_eq!(opencode.says_plan(model), SaysPlan::NotOf, "{model:?}");
        }
        let other = crate::AcpHarness::antigravity();
        assert_eq!(other.says_plan(None), SaysPlan::InSession);
    }

    #[test]
    fn its_service_is_on_this_computer() {
        let at = |url: &str| address(&json!({"url": url}).to_string());
        let here = Some("http://127.0.0.1:4242".to_owned());
        assert_eq!(at("http://127.0.0.1:4242"), here);
        assert_eq!(at("http://127.0.0.1:4242/"), here);
        for other in [
            "http://127.0.0.1:4242@example.com",
            "http://127.0.0.1:4242/x",
            "http://127.0.0.1.example.com:1",
            "https://example.com",
            "http://127.0.0.1:99999",
            "",
        ] {
            assert_eq!(at(other), None, "{other}");
        }
        assert_eq!(address("starting"), None);
    }

    /// Asks the `opencode` on this computer how much of the Go plan is used
    /// (run with `--ignored --nocapture`). It never says whose it is.
    #[test]
    #[ignore = "asks a real OpenCode"]
    fn live_opencode_says_how_much_of_the_go_plan_is_used() {
        use loft_harness::Harness as _;
        let env = std::env::vars().collect();
        let report = crate::AcpHarness::opencode().plan_limits(&env, None);
        println!(
            "{:#?}",
            report.map(|r| aere_limits::opencode::go_plan(&r.unwrap()))
        );
    }

    /// Asks the `opencode` on this computer (run with `--ignored
    /// --nocapture`): nobody's account or key is needed.
    #[test]
    #[ignore = "asks a real OpenCode"]
    fn live_opencode_says_who_pays() {
        use loft_harness::Harness as _;
        let agent = crate::AcpHarness::opencode();
        let env = std::env::vars().collect();
        let mut offered = agent.list_models(&env, None).unwrap().models;
        agent.say_who_pays(&env, None, &mut offered).unwrap();
        let mut groups: Vec<(&str, String, usize)> = Vec::new();
        for model in &offered {
            let of = model.group.as_deref().unwrap_or("-");
            let pays = name(model.pay.clone());
            match groups.iter_mut().find(|g| g.0 == of && g.1 == pays) {
                Some(group) => group.2 += 1,
                None => groups.push((of, pays, 1)),
            }
        }
        println!("{groups:#?}");
        assert!(
            offered
                .iter()
                .any(|m| m.pay.as_ref().is_some_and(Pay::is_free))
        );
    }
}
