// Changed for Aere Agents: new here.
//! The MCP servers an agent has in the person's own settings, which it loads
//! in every chat. A project's chats can go without one (`Given::without`),
//! and one can move into a project and back (`loft-core`'s
//! `project_shared.rs`).
//!
//! A server with a setting we don't know works only where it is. Then
//! [`OwnServer::obstacle`] says why it can't move.

use anyhow::{Context as _, Result};
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;
use std::fmt;
use std::path::Path;

/// Settings are no longer than that.
const MOST: u64 = 32 << 20;
/// More servers than anybody has: settings with more can't be read.
pub const MOST_SERVERS: usize = 300;

/// What a server is, ready to be started by somebody else.
#[derive(Clone, PartialEq, Eq, Hash)]
#[cfg_attr(test, derive(Debug))]
pub enum Runs {
    /// A program and its arguments.
    Program(Vec<String>),
    /// A web address (MCP's Streamable HTTP).
    Web(String),
}

#[derive(Clone, PartialEq, Eq)]
pub struct OwnServer {
    pub name: String,
    /// Off in the agent's settings: no chat has it.
    pub is_on: bool,
    pub runs: Runs,
    /// The variables of a program, or the headers of an address, that are
    /// sent with it.
    pub keys: BTreeMap<String, String>,
    /// Why it only works where it is, in a sentence.
    pub obstacle: Option<String>,
}

/// Never what it runs, nor its keys: some have one in their arguments.
impl fmt::Debug for OwnServer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OwnServer")
            .field("name", &self.name)
            .field("is_on", &self.is_on)
            .field("obstacle", &self.obstacle)
            .finish_non_exhaustive()
    }
}

impl OwnServer {
    pub fn runs_the_same(&self, other: &Self) -> bool {
        (&self.runs, &self.keys) == (&other.runs, &other.keys)
    }
}

/// What an agent's settings call each part of a server.
#[derive(Debug, Clone, Copy)]
pub struct Words {
    /// Its name in a sentence.
    pub agent: &'static str,
    pub url: &'static str,
    pub environment: &'static str,
    pub headers: &'static str,
    /// The `type` of a program and of an address. `None`: it has none.
    pub program: Option<&'static str>,
    pub web: Option<&'static str>,
    /// The program and its arguments are one list.
    pub is_one_list: bool,
}

/// Other names for an address we can reach.
const WEB: [&str; 3] = ["http", "streamable-http", "streamableHttp"];

impl Words {
    /// The servers of `entries`, by name. What is no server is left out.
    pub fn servers(&self, entries: &Value) -> Vec<OwnServer> {
        let entries = entries.as_object().into_iter().flatten();
        let mut all: Vec<_> = entries
            .filter_map(|(name, entry)| Some(self.read(name, entry.as_object()?)))
            .collect();
        all.sort_by(|a, b| a.name.cmp(&b.name));
        all
    }

    pub fn read(&self, name: &str, entry: &Map<String, Value>) -> OwnServer {
        let text = |key: &str| entry.get(key).and_then(Value::as_str);
        let url = text(self.url).or_else(|| text("url"));
        // `None`: something in it isn't text.
        let texts = |value: &Value| -> Option<Vec<String>> {
            let texts = value.as_array()?.iter();
            texts.map(|one| Some(one.as_str()?.to_owned())).collect()
        };
        let args = entry.get("args").filter(|args| !args.is_null());
        let args = args.map_or(Some(Vec::new()), texts);
        let program = match entry.get("command") {
            Some(Value::String(program)) => args.map(|args| [vec![program.clone()], args].concat()),
            Some(line) => texts(line),
            None => Some(Vec::new()),
        };
        let place = match url {
            Some(_) => self.headers,
            None => self.environment,
        };
        let kept = entry.get(place).filter(|kept| !kept.is_null());
        let keys: Option<BTreeMap<_, _>> = match kept {
            None => Some(BTreeMap::new()),
            Some(kept) => kept.as_object().and_then(|kept| {
                let kept = kept.iter();
                kept.map(|(name, value)| Some((name.clone(), value.as_str()?.to_owned())))
                    .collect()
            }),
        };

        let known = |key: &str| {
            let of_its_kind = match url {
                Some(_) => key == self.url || key == "url",
                None => key == "command" || key == "args",
            };
            of_its_kind || key == place || ["type", "enabled", "disabled"].contains(&key)
        };
        let mut other = entry
            .iter()
            .filter(|(key, value)| !known(key) && !says_nothing(key, value));
        let is_ours = match (text("type"), url) {
            (None, _) => true,
            (Some(kind), Some(_)) => WEB.contains(&kind) || self.web == Some(kind),
            (Some(kind), None) => kind == "stdio" || self.program == Some(kind),
        };
        let runs = match url {
            Some(url) => Runs::Web(url.to_owned()),
            None => Runs::Program(program.clone().unwrap_or_default()),
        };
        let shown = |text: &str| crate::modes::line(text, 60);
        let has_all = keys.is_some() && (url.is_some() || program.is_some());
        let obstacle = if !is_ours {
            let kind = shown(text("type").unwrap_or_default());
            Some(format!("It connects in a way ({kind}) that Aere can’t."))
        } else if !has_all {
            Some("Aere can’t read all of its settings.".into())
        } else if runs == Runs::Program(Vec::new()) {
            Some("Aere can’t read what it runs.".into())
        } else if let Some((key, _)) = other.next() {
            let (key, agent) = (shown(key), self.agent);
            Some(format!(
                "It has a setting ({key}) that only {agent} understands."
            ))
        } else {
            None
        };
        let mut own = OwnServer {
            name: name.to_owned(),
            is_on: entry.get("disabled") != Some(&json!(true))
                && entry.get("enabled") != Some(&json!(false)),
            runs,
            keys: keys.unwrap_or_default(),
            obstacle,
        };
        if own.obstacle.is_none() && own.is_filled_in() {
            own.obstacle = Some(format!(
                "{} fills in part of it (like ${{TOKEN}}) when it starts.",
                self.agent
            ));
        }
        own
    }

    /// `server` as an entry of these settings.
    pub fn entry(&self, server: &OwnServer) -> Value {
        let mut entry = Map::new();
        let (kind, place) = match &server.runs {
            Runs::Program(_) => (self.program, self.environment),
            Runs::Web(_) => (self.web, self.headers),
        };
        if let Some(kind) = kind {
            entry.insert("type".into(), json!(kind));
        }
        match &server.runs {
            Runs::Program(line) if self.is_one_list => {
                entry.insert("command".into(), json!(line));
            }
            Runs::Program(line) => {
                entry.insert("command".into(), json!(line.first()));
                entry.insert("args".into(), json!(line.get(1..).unwrap_or_default()));
            }
            Runs::Web(url) => {
                entry.insert(self.url.into(), json!(url));
            }
        }
        if !server.keys.is_empty() {
            entry.insert(place.into(), json!(server.keys));
        }
        Value::Object(entry)
    }
}

impl OwnServer {
    /// Something in it stands for what the agent puts there: `${TOKEN}`,
    /// `{env:TOKEN}`, `{file:~/token}`.
    pub fn is_filled_in(&self) -> bool {
        let line = match &self.runs {
            Runs::Program(line) => line.as_slice(),
            Runs::Web(url) => std::slice::from_ref(url),
        };
        let mut texts = line.iter().chain(self.keys.values());
        texts.any(|text| {
            ["${", "{env:", "{file:"]
                .iter()
                .any(|one| text.contains(one))
        })
    }
}

/// (An empty list of the tools that are allowed, say, does say something.)
fn says_nothing(key: &str, value: &Value) -> bool {
    let is_plain = ["cwd", "env", "environment", "headers", "http_headers"].contains(&key);
    match value {
        Value::Null => true,
        Value::Object(object) => is_plain && object.is_empty(),
        Value::String(text) => is_plain && text.is_empty(),
        _ => false,
    }
}

/// A settings file. `None`: there is none. An error never has any of it.
pub fn settings_file(path: &Path) -> Result<Option<String>> {
    use std::io::Read as _;
    const UNREAD: &str = "its settings can’t be read";
    match std::fs::metadata(path) {
        // (A pipe would have us wait for ever.)
        Ok(about) => anyhow::ensure!(about.is_file(), UNREAD),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            // (A link into a folder that isn't there just now: the settings
            // are somewhere, and nothing is to be written in their place.)
            anyhow::ensure!(std::fs::symlink_metadata(path).is_err(), UNREAD);
            return Ok(None);
        }
        Err(err) => return Err(err).context(UNREAD),
    }
    let file = std::fs::File::open(path).context(UNREAD)?;
    let mut text = String::new();
    file.take(MOST).read_to_string(&mut text)?;
    anyhow::ensure!((text.len() as u64) < MOST, "its settings are too long");
    Ok(Some(text))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn a_link_to_nowhere_isnt_no_settings() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("settings.json");
        assert!(settings_file(&file).unwrap().is_none());
        std::os::unix::fs::symlink(dir.path().join("away"), &file).unwrap();
        assert!(settings_file(&file).is_err());
    }

    const CLAUDE: Words = Words {
        agent: "Claude Code",
        url: "url",
        environment: "env",
        headers: "headers",
        program: Some("stdio"),
        web: Some("http"),
        is_one_list: false,
    };
    const OPENCODE: Words = Words {
        agent: "OpenCode",
        environment: "environment",
        program: Some("local"),
        web: Some("remote"),
        is_one_list: true,
        ..CLAUDE
    };
    const ANTIGRAVITY: Words = Words {
        agent: "Antigravity",
        url: "serverUrl",
        program: None,
        web: None,
        ..CLAUDE
    };

    fn read(words: Words, entry: Value) -> OwnServer {
        words.read("one", entry.as_object().unwrap())
    }

    fn program(line: &[&str]) -> Runs {
        Runs::Program(line.iter().map(|word| (*word).to_owned()).collect())
    }

    #[test]
    fn each_agents_words_say_the_same() {
        let keys = BTreeMap::from([("TOKEN".to_owned(), "k".to_owned())]);
        for (words, entry) in [
            (
                CLAUDE,
                json!({"type": "stdio", "command": "npx", "args": ["x"], "env": {"TOKEN": "k"}}),
            ),
            (
                OPENCODE,
                json!({"type": "local", "command": ["npx", "x"], "environment": {"TOKEN": "k"}}),
            ),
            (
                ANTIGRAVITY,
                json!({"command": "npx", "args": ["x"], "env": {"TOKEN": "k"}, "disabled": false}),
            ),
        ] {
            let own = read(words, entry);
            assert_eq!((&own.runs, &own.keys), (&program(&["npx", "x"]), &keys));
            assert!(own.is_on && own.obstacle.is_none(), "{own:?}");
        }
        for (words, entry) in [
            (
                CLAUDE,
                json!({"type": "http", "url": "https://a.example", "headers": {"TOKEN": "k"}}),
            ),
            (
                OPENCODE,
                json!({"type": "remote", "url": "https://a.example", "headers": {"TOKEN": "k"}}),
            ),
            (
                ANTIGRAVITY,
                json!({"serverUrl": "https://a.example", "headers": {"TOKEN": "k"}}),
            ),
        ] {
            let own = read(words, entry);
            let web = Runs::Web("https://a.example".into());
            assert_eq!((own.runs, own.keys), (web, keys.clone()));
            assert_eq!(own.obstacle, None);
        }
    }

    #[test]
    fn what_is_written_is_read_as_it_was() {
        let web = Runs::Web("https://a.example/mcp?x=1".into());
        let keyed = BTreeMap::from([("A-B".to_owned(), "c \"d\"\\".to_owned())]);
        for words in [CLAUDE, OPENCODE, ANTIGRAVITY] {
            for runs in [program(&["npx"]), program(&["/a b", "-e", ""]), web.clone()] {
                for keys in [BTreeMap::new(), keyed.clone()] {
                    let own = OwnServer {
                        name: "one".into(),
                        is_on: true,
                        runs: runs.clone(),
                        keys,
                        obstacle: None,
                    };
                    assert_eq!(read(words, words.entry(&own)), own);
                }
            }
        }
    }

    #[test]
    fn what_only_its_agent_understands_stays_there() {
        let why = |entry: Value| read(CLAUDE, entry).obstacle.unwrap_or_default();
        let is = |entry: Value, has: &str| {
            let why = why(entry);
            assert!(why.contains(has), "{why:?}: {has}");
        };
        is(json!({"command": "npx", "timeout": 5}), "(timeout)");
        is(json!({"type": "sse", "url": "https://a.example"}), "(sse)");
        is(
            json!({"type": "stdio", "url": "https://a.example"}),
            "(stdio)",
        );
        is(json!({}), "what it runs");
        is(json!({"command": [1]}), "all of its settings");
        is(
            json!({"command": "npx", "args": [1]}),
            "all of its settings",
        );
        is(
            json!({"command": "npx", "env": {"PORT": 1}}),
            "all of its settings",
        );
        for text in ["${TOKEN}", "{env:TOKEN}", "{file:~/token}"] {
            is(json!({"command": "npx", "args": [text]}), "fills in part");
            is(
                json!({"command": "npx", "env": {"A": text}}),
                "fills in part",
            );
            let web = json!({"type": "http", "url": format!("https://a.example/{text}")});
            is(web, "fills in part");
        }
        is(
            json!({"command": "npx", "enabled_tools": []}),
            "(enabled_tools)",
        );
        // What is empty says nothing.
        assert_eq!(
            why(json!({"command": "npx", "args": null, "env": null, "headers": {}, "cwd": ""})),
            ""
        );
    }

    #[test]
    fn one_that_is_off_is_none_of_a_chats() {
        assert!(!read(CLAUDE, json!({"command": "a", "disabled": true})).is_on);
        assert!(!read(CLAUDE, json!({"command": "a", "enabled": false})).is_on);
        let all = CLAUDE.servers(&json!({"b": {"command": "x"}, "c": 1, "a": {"command": "x"}}));
        let names: Vec<_> = all.iter().map(|one| &*one.name).collect();
        assert_eq!(names, ["a", "b"]);
        assert!(CLAUDE.servers(&Value::Null).is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn only_a_file_is_read() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings");
        assert_eq!(settings_file(&path).unwrap(), None);
        let made = std::process::Command::new("mkfifo").arg(&path).status();
        assert!(made.unwrap().success());
        assert!(settings_file(&path).is_err());
        assert!(settings_file(dir.path()).is_err());
    }

    #[test]
    fn nothing_secret_is_in_what_is_logged_of_it() {
        let entry = json!({"command": "npx", "args": ["--key", "sk-1"], "env": {"A": "sk-2"}});
        assert!(!format!("{:?}", read(CLAUDE, entry)).contains("sk-"));
    }
}
