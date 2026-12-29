//! How a server that came in a plugin is started: the plugin's own words, with its blanks still in them.
//!
//! A plugin writes `${NAME}` where something of the person's goes (a key), and `${CLAUDE_PLUGIN_ROOT}` where its own files are. That is filled
//! in when the server starts, so what is saved of it never holds a key. What can be filled in is what Claude Code and Codex document for a
//! plugin's `.mcp.json`; anything else stays as it is written.

use crate::{Launch, address, words};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::ops::Range;
use std::path::{Path, PathBuf};
use url::Url;

const ROOT: [&str; 3] = ["CLAUDE_PLUGIN_ROOT", "PLUGIN_ROOT", "extensionPath"];
const DATA: [&str; 2] = ["CLAUDE_PLUGIN_DATA", "PLUGIN_DATA"];
const PROJECT: [&str; 3] = ["CLAUDE_PROJECT_DIR", "workspaceFolder", "workspacePath"];

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Recipe {
    /// A program, with its arguments and variables…
    pub command: Option<String>,
    pub args: Vec<String>,
    pub env: BTreeMap<String, String>,
    /// …and where it starts, from the plugin's folder: "" is that one itself. `None`: it doesn't say.
    pub folder: Option<String>,
    /// …or a web address with its headers.
    pub url: Option<String>,
    pub headers: BTreeMap<String, String>,
    /// Blanks among its variables that its maker has a default for: left empty, the program isn't given them.
    pub optional: Vec<String>,
}

/// Where the plugin's files are, and where it may keep its own.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Places {
    pub root: PathBuf,
    pub data: PathBuf,
}

/// One `${…}` that can be filled in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Blank {
    pub name: String,
    /// `${NAME:-this}`
    pub fallback: Option<String>,
    /// We have it: nobody is asked.
    pub is_place: bool,
    at: Range<usize>,
}

impl Blank {
    pub fn is_asked(&self) -> bool {
        self.fallback.is_none() && !self.is_place
    }
}

/// What every computer has a value for.
fn own_value(name: &str) -> Option<String> {
    let home = || std::env::home_dir().map(|home| home.to_string_lossy().into_owned());
    match name {
        "HOME" | "PWD" => home(),
        "USER" | "LOGNAME" => std::env::var("USER")
            .or_else(|_| std::env::var("USERNAME"))
            .ok(),
        "TMPDIR" => Some(std::env::temp_dir().to_string_lossy().into_owned()),
        "SHELL" => Some("/bin/sh".into()),
        "LANG" => Some("en_US.UTF-8".into()),
        // (What it really is comes with the start.)
        "PATH" => Some(String::new()),
        "USERPROFILE" | "APPDATA" | "LOCALAPPDATA" | "TEMP" | "TMP" if cfg!(windows) => {
            std::env::var(name).ok()
        }
        _ => None,
    }
}

pub fn is_name(name: &str) -> bool {
    !name.starts_with(|c: char| c.is_ascii_digit())
        && !name.is_empty()
        && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}

pub fn blanks(text: &str) -> Vec<Blank> {
    let (mut found, mut rest) = (Vec::new(), 0);
    while let Some(open) = text[rest..].find("${").map(|at| rest + at)
        && let Some(close) = text[open..].find('}').map(|at| open + at)
    {
        rest = close + 1;
        let (name, fallback) = match text[open + 2..close].split_once(":-") {
            Some((name, fallback)) => (name, Some(fallback.to_owned())),
            None => (&text[open + 2..close], None),
        };
        // (Claude Code's own settings of a plugin.)
        let name = name.strip_prefix("user_config.").unwrap_or(name);
        let name = name.strip_prefix("env:").unwrap_or(name);
        if !is_name(name) {
            continue;
        }
        let is_ours = [&ROOT[..], &DATA, &PROJECT]
            .iter()
            .any(|names| names.contains(&name));
        found.push(Blank {
            name: name.to_owned(),
            fallback,
            is_place: is_ours || own_value(name).is_some(),
            at: open..rest,
        });
    }
    found
}

pub fn filled(text: &str, keys: &BTreeMap<String, String>, places: Option<&Places>) -> String {
    let shown = |path: &Path| path.to_string_lossy().into_owned();
    let mut text = text.to_owned();
    for blank in blanks(&text).into_iter().rev() {
        let name = blank.name.as_str();
        let value = if ROOT.contains(&name) {
            places.map(|places| shown(&places.root))
        } else if DATA.contains(&name) {
            places.map(|places| shown(&places.data))
        } else if PROJECT.contains(&name) {
            // It works for all chats of the project, wherever each of them is.
            own_value("HOME")
        } else {
            let key = keys.get(name).filter(|key| !key.is_empty()).cloned();
            key.or_else(|| own_value(name)).or(blank.fallback)
        };
        if let Some(value) = value {
            text.replace_range(blank.at, &value);
        }
    }
    text
}

/// `path`, from the folder `from` of the plugin (both with `/`), as names one below the other. `None`: it leads out of the plugin.
pub fn within(path: &str, from: &str) -> Option<String> {
    let mut names: Vec<&str> = Vec::new();
    for name in from.split('/').chain(path.split('/')) {
        match name {
            "" | "." => {}
            ".." => drop(names.pop()?),
            name => names.push(name),
        }
    }
    Some(names.join("/"))
}

/// "${CLAUDE_PLUGIN_ROOT}/app" and "./app" as "/app", "./app". `None`: it isn't in the plugin's folder.
pub fn in_plugin(folder: &str) -> Option<String> {
    for name in ROOT {
        if let Some(rest) = folder.strip_prefix(&format!("${{{name}}}")) {
            return Some(rest.to_owned());
        }
    }
    let is_elsewhere = folder.starts_with(['/', '~']) || Path::new(folder).is_absolute();
    (!is_elsewhere && !folder.contains("${")).then(|| folder.to_owned())
}

impl Recipe {
    pub fn is_web(&self) -> bool {
        self.url.is_some()
    }

    /// Everything a blank can be in.
    fn texts(&self) -> impl Iterator<Item = &String> {
        let one = self.command.iter().chain(&self.url).chain(&self.args);
        one.chain(self.env.values()).chain(self.headers.values())
    }

    /// The names of the keys the person has to give, in the order they are used. One the plugin has a value for isn't asked for.
    pub fn key_names(&self) -> Vec<String> {
        let mut names = Vec::new();
        for blank in self.texts().flat_map(|text| blanks(text)) {
            if blank.is_asked() && !names.contains(&blank.name) {
                names.push(blank.name);
            }
        }
        names
    }

    /// How many times it has the blank `name`.
    pub fn uses(&self, name: &str) -> usize {
        let all = self.texts().flat_map(|text| blanks(text));
        all.filter(|blank| blank.name == name).count()
    }

    /// Its address up to the path: "https://mcp.example.com", "https://${HOST}", "${URL}". (A default may have an address in it.)
    fn site(&self) -> Option<&str> {
        let url = self.url.as_deref()?;
        let blanks = blanks(url);
        let is_free = |at: &usize| !blanks.iter().any(|blank| blank.at.contains(at));
        let mut marks = url.match_indices("://").map(|(at, _)| at);
        let start = marks.find(is_free).map_or(0, |at| at + 3);
        let ends = url[start..].match_indices(['/', '?', '#']);
        let end = ends.map(|(at, _)| start + at).find(is_free);
        Some(&url[..end.unwrap_or(url.len())])
    }

    /// The blank that is all of where its address leads: an address of the person's own, not a key.
    pub fn address_name(&self) -> Option<String> {
        let site = self.site()?;
        let blank = blanks(site).into_iter().next()?;
        let before = site[..blank.at.start].to_ascii_lowercase();
        let is_all = blank.at.end == site.len() && ["", "https://", "http://"].contains(&&*before);
        (is_all && blank.is_asked()).then_some(blank.name)
    }

    /// Whether a user or a password is in its address: no way to give a key that is taken here.
    pub fn has_login(&self) -> bool {
        self.site().is_some_and(|site| {
            let blanks = blanks(site);
            let mut marks = site.match_indices('@');
            marks.any(|(at, _)| !blanks.iter().any(|blank| blank.at.contains(&at)))
        })
    }

    /// Whose server it is ("….example.com" when a part of that is a blank). `None`: the person says that, or it is a program.
    pub fn host(&self) -> Option<String> {
        const MARK: &str = "aere-blank";
        let site = self.site().filter(|_| self.address_name().is_none())?;
        // As it will be filled in, all of it: one that is asked for elsewhere is given here too, whatever this place has for it.
        let marks = (self.key_names().into_iter()).map(|name| (name, MARK.to_owned()));
        let filled = filled(self.url.as_deref()?, &marks.collect(), None);
        let has_host = |url: &Url| url.host_str().is_some_and(|host| !host.is_empty());
        let url = Url::parse(&filled).ok().filter(has_host);
        let url = url.or_else(|| {
            Url::parse(&format!("https://{filled}"))
                .ok()
                .filter(has_host)
        });
        let Some(url) = url else {
            // (It is refused before anybody is shown this.)
            return Some(site.to_owned());
        };
        let host = url.host_str()?.replace(MARK, "…");
        Some(match url.port() {
            Some(port) => format!("{host}:{port}"),
            None => host,
        })
    }

    /// `keys`, with what was typed for its address as the address needs it: "https://me.example.com/" where only the host goes.
    fn fitted(&self, keys: &BTreeMap<String, String>) -> BTreeMap<String, String> {
        let mut keys = keys.clone();
        let (Some(url), Some(name)) = (&self.url, self.address_name()) else {
            return keys;
        };
        let Some(typed) = keys.get_mut(&name) else {
            return keys;
        };
        let mut value = typed.trim();
        let is_whole = url.starts_with("${");
        if !is_whole {
            for before in ["https://", "http://"] {
                let start = value.get(..before.len());
                if start.is_some_and(|start| start.eq_ignore_ascii_case(before)) {
                    value = &value[before.len()..];
                }
            }
        }
        if !is_whole || self.site() != Some(url) {
            value = value.trim_end_matches('/');
        }
        *typed = value.to_owned();
        keys
    }

    /// For the person: "npx -y some-server", "https://mcp.example.com/mcp".
    pub fn target(&self) -> String {
        if let Some(url) = &self.url {
            return url.clone();
        }
        let words = self.command.iter().chain(&self.args);
        words
            .map(|word| words::quoted(word))
            .collect::<Vec<_>>()
            .join(" ")
    }

    /// What to start. `None`: it can't be (a key that isn't there, an address that isn't one, or not over https; a file that isn't the plugin's).
    /// `path`: where programs are.
    pub fn launch(
        &self,
        keys: &BTreeMap<String, String>,
        places: Option<&Places>,
        path: Option<&str>,
    ) -> Option<Launch> {
        // (One of the plugin's other servers may ask for something that this one has a value for.)
        let asked = self.key_names();
        let mut keys = self.fitted(keys);
        keys.retain(|name, _| asked.contains(name));
        let given = |name: &String| keys.get(name).filter(|key| !key.is_empty()).cloned();
        let secrets: Vec<String> = asked.iter().filter_map(given).collect();
        let is_left = |name: &&String| given(name).is_none() && !self.optional.contains(name);
        if asked.iter().any(|name| is_left(&name)) {
            return None;
        }
        let left: Vec<&String> = self
            .optional
            .iter()
            .filter(|name| given(name).is_none())
            .collect();
        if let Some(path) = path {
            keys.entry("PATH".into()).or_insert_with(|| path.to_owned());
        }
        let fill = |text: &str| filled(text, &keys, places);
        if let Some(url) = &self.url {
            let url = address::web(&fill(url)).filter(address::may_reach)?;
            let headers = self.headers.iter();
            return Some(Launch::Web {
                url,
                headers: headers
                    .map(|(name, value)| (name.clone(), fill(value)))
                    .collect(),
                secrets,
            });
        }
        let mut command = self
            .command
            .as_deref()
            .map(fill)
            .filter(|command| !command.is_empty())?;
        let start = match &self.folder {
            Some(folder) => Some(within(folder, "")?),
            None => None,
        };
        // "./server" is the plugin's own program: from the folder it starts in, else from the plugin's.
        if let Some(rest) = command.strip_prefix("~/") {
            command = std::env::home_dir()?
                .join(rest)
                .to_string_lossy()
                .into_owned();
        } else if command.contains('/') && !Path::new(&command).is_absolute() {
            let own = within(&command, start.as_deref().unwrap_or_default())?;
            command = below(&places?.root, &own).to_string_lossy().into_owned();
        }
        let (mut plain, mut with_keys) = (BTreeMap::new(), BTreeMap::new());
        for (name, value) in &self.env {
            let blanks = blanks(value);
            if blanks.iter().any(|blank| left.contains(&&blank.name)) {
                continue;
            }
            let into = match blanks.iter().any(Blank::is_asked) {
                true => &mut with_keys,
                false => &mut plain,
            };
            into.insert(name.clone(), fill(value));
        }
        if let Some(places) = places {
            for (name, place) in [(ROOT[0], &places.root), (DATA[0], &places.data)] {
                plain.insert(name.into(), place.to_string_lossy().into_owned());
            }
        }
        Some(Launch::Program {
            command,
            args: self.args.iter().map(|arg| fill(arg)).collect(),
            keys: with_keys,
            vars: plain,
            path: path.map(str::to_owned),
            folder: match start {
                Some(start) => Some(below(&places?.root, &start)),
                None => None,
            },
            secrets,
        })
    }
}

fn below(root: &Path, names: &str) -> PathBuf {
    let names = names.split('/').filter(|name| !name.is_empty());
    names.fold(root.to_owned(), |path, name| path.join(name))
}
