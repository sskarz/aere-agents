//! The project's own MCP servers ("tools"), and their keys.
//!
//! ```text
//! <kits>/<project>/tools.json    what each is called, what it runs or where it is, the names of its keys
//!                 /keys.json     the keys themselves, and the person's sign-ins; only the person's account can read it
//! ```
//!
//! No key is in any other file, nor in a log, an event or what a tool is shown as. An agent is given neither file (`aere-servers`).

use crate::{Kit, Refusal, is_unseen, no, read};
use aere_servers::recipe::Places;
use aere_servers::{Launch, Recipe, Wanted, address, words};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::io;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, PoisonError};
use uuid::Uuid;

pub const MAX_TOOLS: usize = 20;
pub const MAX_KEYS: usize = 6;
const MAX_NAME: usize = 40;
const MAX_TARGET: usize = 4000;
const MAX_KEY_NAME: usize = 100;
const MAX_KEY: usize = 8000;

pub type Keys = BTreeMap<String, String>;

/// One MCP server of a project.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Tool {
    pub id: Uuid,
    pub name: String,
    /// What the person typed: a command line, or an http(s) address.
    pub target: String,
    /// The variables (of a command) or headers (of an address) whose values are kept apart, in the order typed.
    #[serde(default)]
    pub key_names: Vec<String>,
    #[serde(default = "yes")]
    pub is_on: bool,
    /// How many tools it had when last checked. `None`: it never was, or the last check failed.
    #[serde(default)]
    pub tool_count: Option<u32>,
    /// Why it couldn't start the last time it was tried, in a sentence.
    #[serde(default)]
    pub problem: Option<String>,
    /// The next start that gets as far as the program or the address shows that `problem` is over: its key was missing, say. Not for what only
    /// a check can see.
    #[serde(default)]
    pub starts_clear_problem: bool,
    /// It wants the person to sign in, or they did. `None`: it never asked.
    #[serde(default)]
    pub sign_in: Option<SignIn>,
    /// The plugin it came with. `None`: the person typed it.
    #[serde(default)]
    pub plugin: Option<PartOf>,
    /// It was in agents' own settings and moved here. `None`: it wasn't.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin: Option<Origin>,
    /// It came back without its keys: it stays off until the person typed them.
    #[serde(default, skip_serializing_if = "is_no")]
    pub lacks_keys: bool,
}

/// Where a tool that moved into a project came from, and can go back to.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Origin {
    /// What it is called there.
    pub name: String,
    pub agents: Vec<String>,
}

/// A server of a plugin that the person added (`plugins.rs`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PartOf {
    pub id: String,
    /// What the plugin calls it.
    pub server: String,
    /// What is started. ([`Tool::target`] is only for reading then.)
    pub recipe: Recipe,
}

fn yes() -> bool {
    true
}

#[expect(clippy::trivially_copy_pass_by_ref, reason = "serde hands it over so")]
fn is_no(flag: &bool) -> bool {
    !flag
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct SignIn {
    /// The person's sign-in is with the keys.
    pub is_done: bool,
    /// It wants one, or another that allows more.
    pub is_wanted: bool,
    /// What it said about it. `more`: the person is signed in, and it needs them to allow more. (Else a wish while they are signed in is over as
    /// soon as it works.)
    pub said: Wanted,
}

impl Tool {
    pub fn is_web(&self) -> bool {
        match &self.plugin {
            Some(part) => part.recipe.is_web(),
            None => address::looks_like_web(&self.target),
        }
    }

    /// Whether it came with the plugin `id`.
    pub fn is_of(&self, id: &str) -> bool {
        self.plugin.as_ref().is_some_and(|part| part.id == id)
    }

    /// Whether it starts the same.
    fn is_as(&self, other: &Self) -> bool {
        let what = |tool: &Self| {
            (
                tool.target.clone(),
                tool.key_names.clone(),
                tool.plugin.clone(),
            )
        };
        what(self) == what(other)
    }

    /// What agents know the server by: "discord_3f9a". Part of its id is in it, so two tools called the same, or the person's own server of
    /// that name, are never taken for each other, and it stays the same when only the case or the marks of the name change.
    pub fn server_name(&self) -> String {
        let id = self.id.simple().to_string();
        // (Its end: the ones made in the same weeks begin alike.)
        format!("{}_{}", slug(&self.name), &id[id.len() - 4..])
    }

    /// What to start, with its keys filled in. `places`: where the files are of the plugin it came with. `path`: where programs are.
    pub fn launch(
        &self,
        keys: &Keys,
        places: Option<&Places>,
        path: Option<&str>,
    ) -> Result<Launch, Refusal> {
        let optional = self.plugin.iter().flat_map(|part| &part.recipe.optional);
        let optional: Vec<&String> = optional.collect();
        let missing = |name: &&String| {
            keys.get(*name).is_none_or(String::is_empty) && !optional.contains(name)
        };
        if let Some(name) = self.key_names.iter().find(missing) {
            return no(format!("Its key {name} is missing."));
        }
        if let Some(part) = &self.plugin {
            let launch = part.recipe.launch(keys, places, path);
            return launch.ok_or_else(|| {
                Refusal(match part.recipe.is_web() {
                    true => "Its address isn’t one Aere can use.".into(),
                    false => "What it runs can’t be read.".into(),
                })
            });
        }
        let named = self.key_names.iter();
        let keys = named.filter_map(|name| Some((name.clone(), keys.get(name)?.clone())));
        if self.is_web() {
            let url = address::web(self.target.trim()).filter(address::may_reach);
            let Some(url) = url else {
                return no("Its address isn’t one Aere can use.");
            };
            return Ok(Launch::Web {
                url,
                headers: keys.collect(),
                secrets: Vec::new(),
            });
        }
        let Some(words) = words::split(&self.target, std::env::home_dir().as_deref()) else {
            return no("What it runs can’t be read.");
        };
        let mut words = words.into_iter();
        Ok(Launch::Program {
            command: words.next().unwrap_or_default(),
            args: words.collect(),
            keys: keys.collect(),
            vars: BTreeMap::new(),
            path: path.map(str::to_owned),
            folder: None,
            secrets: Vec::new(),
        })
    }
}

/// 1 to 20 letters, digits and dashes. Never one that reads as Aere's own server: what that one may do without a question must not pass to a
/// tool with its name.
fn slug(name: &str) -> String {
    const LONGEST: usize = 20;
    let mut slug = String::new();
    for c in name.chars().flat_map(char::to_lowercase) {
        if slug.len() == LONGEST {
            break;
        }
        if c.is_ascii_alphanumeric() {
            slug.push(c);
        } else if !slug.is_empty() && !slug.ends_with('-') {
            slug.push('-');
        }
    }
    let slug = slug.trim_end_matches('-');
    if slug.is_empty() {
        "tool".into()
    } else if slug.starts_with("aere") || slug.starts_with("agentloft") {
        format!("my-{slug}")
    } else {
        slug.into()
    }
}

/// A tool as the person types it.
#[derive(Clone, PartialEq, Eq)]
pub struct Draft {
    pub id: Uuid,
    pub name: String,
    pub target: String,
    /// `None`: the one that is saved stays.
    pub keys: Vec<(String, Option<String>)>,
}

impl fmt::Debug for Draft {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let keys = self.keys.iter().map(|(name, _)| name);
        f.debug_struct("Draft")
            .field("name", &self.name)
            .field("keys", &keys.collect::<Vec<_>>())
            .finish_non_exhaustive()
    }
}

impl Draft {
    /// Without what surrounds what was typed, and without rows with nothing in them.
    fn trimmed(mut self) -> Self {
        let trim = |text: &mut String| *text = text.trim().to_owned();
        self.name = self.name.split_whitespace().collect::<Vec<_>>().join(" ");
        trim(&mut self.target);
        for (name, value) in &mut self.keys {
            trim(name);
            value.iter_mut().for_each(trim);
        }
        self.keys.retain(|(name, value)| {
            !name.is_empty() || value.as_ref().is_some_and(|v| !v.is_empty())
        });
        self
    }

    /// What is wrong with it, in a sentence. `others`: the project's other tools. `saved`: the names whose keys are saved.
    fn check(&self, others: &[&Tool], saved: &Keys) -> Result<(), Refusal> {
        if self.name.is_empty() {
            return no("Give it a name.");
        }
        if self.name.chars().count() > MAX_NAME || self.name.chars().any(is_unseen) {
            return no(format!("Use a shorter name ({MAX_NAME} letters or fewer)."));
        }
        let is_same = |tool: &&&Tool| tool.name.to_lowercase() == self.name.to_lowercase();
        if others.iter().any(|tool| is_same(&tool)) {
            return no(format!(
                "This project already has a tool called {}.",
                self.name
            ));
        }
        if others.len() >= MAX_TOOLS {
            return no(format!("A project can have {MAX_TOOLS} tools of its own."));
        }
        if self.target.is_empty() {
            return no("Type the command it runs, or its web address.");
        }
        if self.target.chars().count() > MAX_TARGET || self.target.chars().any(is_unseen) {
            return no("Type the command on one line.");
        }
        let is_web = address::looks_like_web(&self.target);
        if is_web {
            let Some(url) = address::web(&self.target) else {
                return no("That isn’t a web address.");
            };
            if !address::may_reach(&url) {
                return no("Use an address that starts with https.");
            }
        } else {
            let command = words::split(&self.target, std::env::home_dir().as_deref());
            let Some(command) = command.and_then(|words| words.into_iter().next()) else {
                return no("Type the command it runs, or its web address.");
            };
            // (A shell would take it for a variable; here it would be a program's name, with a key in it that is shown.)
            if let Some((name, _)) = command.split_once('=')
                && is_key_name(name, false)
            {
                let name = crate::shown(name);
                return no(format!(
                    "Add {name} as a key instead of typing it before the command."
                ));
            }
            let is_name = !command.contains(std::path::is_separator);
            if !is_name && !Path::new(&command).is_absolute() {
                return no(if cfg!(windows) {
                    r"Type the program’s whole path, like C:\Tools\server.exe."
                } else {
                    "Type the program’s whole path, starting with / or ~/."
                });
            }
        }
        self.check_keys(is_web, saved)
    }

    fn check_keys(&self, is_web: bool, saved: &Keys) -> Result<(), Refusal> {
        if self.keys.len() > MAX_KEYS {
            return no(format!("A tool can have {MAX_KEYS} keys."));
        }
        let mut seen = Vec::new();
        for (name, value) in &self.keys {
            if name.is_empty() {
                return no(if is_web {
                    "Type the header each key goes in, like Authorization."
                } else {
                    "Type each key’s name, like DISCORD_TOKEN."
                });
            }
            let shown = crate::shown(name);
            let lower = name.to_ascii_lowercase();
            if name.len() > MAX_KEY_NAME || !is_key_name(name, is_web) {
                return no(if is_web {
                    format!("“{shown}” can’t be a header’s name. Use letters, numbers and dashes.")
                } else {
                    format!(
                        "“{shown}” can’t be a key’s name. Use letters, numbers and underscores."
                    )
                });
            }
            if is_kept(&lower, is_web) {
                return no(format!("“{shown}” can’t be set here."));
            }
            if seen.contains(&lower) {
                return no(format!("{shown} is there twice."));
            }
            seen.push(lower);
            match value {
                None if saved.contains_key(name) => {}
                None => return no(format!("Paste the key for {shown}.")),
                Some(value) if value.is_empty() => {
                    return no(format!("Paste the key for {shown}."));
                }
                Some(value)
                    if value.chars().count() > MAX_KEY || value.chars().any(char::is_control) =>
                {
                    return no(format!(
                        "The key for {shown} has a line break or another hidden character in it. Paste it again."
                    ));
                }
                Some(_) => {}
            }
        }
        Ok(())
    }
}

fn is_key_name(name: &str, is_web: bool) -> bool {
    if is_web {
        return name.chars().all(|c| c.is_ascii_alphanumeric() || c == '-');
    }
    !name.starts_with(|c: char| c.is_ascii_digit())
        && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// What decides which program runs, or what is loaded into it, isn't a key. Nor is what the way to a web address needs for itself.
fn is_kept(lower: &str, is_web: bool) -> bool {
    if is_web {
        const OURS: [&str; 9] = [
            "host",
            "content-length",
            "content-type",
            "accept",
            "accept-encoding",
            "connection",
            "transfer-encoding",
            "mcp-session-id",
            "mcp-protocol-version",
        ];
        return OURS.contains(&lower);
    }
    const NAMES: [&str; 14] = [
        "path",
        "pathext",
        "home",
        "userprofile",
        "systemroot",
        "comspec",
        "shell",
        "ifs",
        "env",
        "bash_env",
        "node_options",
        "pythonpath",
        "pythonstartup",
        "pythonhome",
    ];
    const STARTS: [&str; 5] = ["dyld_", "ld_", "aere_", "agentloft_", "npm_config_"];
    NAMES.contains(&lower) || STARTS.iter().any(|start| lower.starts_with(start))
}

/// `tools.json`
#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct Tools {
    pub tools: Vec<Tool>,
}

/// `keys.json`
#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct Kept {
    /// By the tool.
    pub keys: BTreeMap<Uuid, Keys>,
    /// As whoever signs in writes them.
    pub sign_ins: BTreeMap<Uuid, String>,
}

/// The tool each project lost last, with its keys, to be put back. It is nowhere but here: none is left behind when Aere ends.
#[derive(Default)]
pub(crate) struct Taken(Mutex<HashMap<std::path::PathBuf, Last>>);

/// A tool that was taken out.
#[derive(Debug, PartialEq, Eq)]
pub struct TakenOut {
    /// For [`Kit::let_go`]: this one time.
    pub time: u64,
    /// The sign-in of the one taken out before it, which can't be put back any more, for whoever tells its service.
    pub gone: Option<String>,
}

struct Last {
    time: u64,
    at: usize,
    tool: Tool,
    keys: Option<Keys>,
    sign_in: Option<String>,
}

impl Taken {
    pub(crate) fn origins(&self) -> Vec<Origin> {
        let all = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        all.values()
            .filter_map(|last| last.tool.origin.clone())
            .collect()
    }
}

impl fmt::Debug for Taken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Taken")
    }
}

const GONE: &str = "This tool isn’t in the project any more.";

fn needs_keys(names: &[String]) -> String {
    match names {
        [name] => format!("Its key has to be typed again: {name}."),
        names => format!("Its keys have to be typed again: {}.", names.join(", ")),
    }
}

const OF_PLUGIN: &str = "It is part of a plugin. Change that one instead.";

impl Kit {
    pub(crate) fn read_tools(&self) -> Result<Tools, Refusal> {
        match read(&self.folder.join("tools.json"))? {
            // (Never written over when it can't be read: the person would lose the list.)
            Some(text) => serde_json::from_str(&text)
                .or_else(|err| no(format!("The project’s list of tools is damaged: {err}"))),
            None => Ok(Tools::default()),
        }
    }

    pub(crate) fn save_tools(&self, tools: &Tools) -> Result<(), Refusal> {
        self.make()?;
        let text = serde_json::to_vec_pretty(tools).map_err(io::Error::other)?;
        let file = self.folder.join("tools.json");
        Ok(loft_config::replace_private(&file, &text)?)
    }

    pub(crate) fn read_kept(&self) -> Result<Kept, Refusal> {
        match read(&self.folder.join("keys.json"))? {
            // (Not why: that could have some of a key in it.)
            Some(text) => serde_json::from_str(&text)
                .or_else(|_| no("The project’s keys can’t be read: their file is damaged.")),
            None => Ok(Kept::default()),
        }
    }

    pub(crate) fn save_kept(&self, kept: &Kept) -> Result<(), Refusal> {
        let file = self.folder.join("keys.json");
        if kept.keys.is_empty() && kept.sign_ins.is_empty() {
            return match std::fs::remove_file(file) {
                Err(err) if err.kind() != io::ErrorKind::NotFound => Err(err.into()),
                _ => Ok(()),
            };
        }
        self.make()?;
        let text = serde_json::to_vec(kept).map_err(io::Error::other)?;
        Ok(loft_config::replace_private(&file, &text)?)
    }

    pub fn tools(&self) -> Result<Vec<Tool>, Refusal> {
        Ok(self.read_tools()?.tools)
    }

    pub fn tool(&self, id: Uuid) -> Result<Tool, Refusal> {
        let mut tools = self.read_tools()?.tools.into_iter();
        tools.find(|tool| tool.id == id).ok_or(Refusal(GONE.into()))
    }

    pub fn keys_of(&self, id: Uuid) -> Result<Keys, Refusal> {
        Ok(self.read_kept()?.keys.remove(&id).unwrap_or_default())
    }

    /// What `draft` is as a tool, with all of its keys, as it would be saved. A refusal says what is wrong with it.
    pub fn drafted(&self, draft: Draft) -> Result<(Tool, Keys), Refusal> {
        let draft = draft.trimmed();
        let tools = self.read_tools()?.tools;
        let old = tools.iter().find(|tool| tool.id == draft.id);
        if old.is_some_and(|old| old.plugin.is_some()) {
            return no(OF_PLUGIN);
        }
        // (A plugin's own may be called the same.)
        let is_other = |tool: &&Tool| tool.id != draft.id && tool.plugin.is_none();
        let others: Vec<&Tool> = tools.iter().filter(is_other).collect();
        let saved = if draft.keys.iter().any(|(_, value)| value.is_none()) {
            self.keys_of(draft.id)?
        } else {
            Keys::new()
        };
        draft.check(&others, &saved)?;
        let is_same = old.is_some_and(|old| old.target == draft.target);
        let key_names: Vec<String> = draft.keys.iter().map(|(name, _)| name.clone()).collect();
        // With a key of its own that says who asks there is nothing to sign in to, and a sign-in is for the address it was made at.
        let has_own = (key_names.iter()).any(|name| name.eq_ignore_ascii_case("authorization"));
        let tool = Tool {
            id: draft.id,
            name: draft.name,
            target: draft.target,
            key_names,
            is_on: old.is_none_or(|old| old.is_on || old.lacks_keys),
            tool_count: None,
            problem: None,
            starts_clear_problem: false,
            sign_in: (old.filter(|_| is_same && !has_own)).and_then(|old| old.sign_in.clone()),
            plugin: None,
            origin: old.and_then(|old| old.origin.clone()),
            lacks_keys: false,
        };
        let keys = draft.keys.into_iter().filter_map(|(name, value)| {
            let value = value.or_else(|| saved.get(&name).cloned())?;
            Some((name, value))
        });
        Ok((tool, keys.collect()))
    }

    /// Adds the tool, or puts it in the place of the one with its id. `found`: what a check of just this one came to, if it was checked.
    /// Gives back the sign-in that goes, for whoever tells its service.
    pub fn save_tool(
        &self,
        draft: Draft,
        found: Option<&Found>,
    ) -> Result<Option<String>, Refusal> {
        let _alone = self.alone();
        self.save(draft, found, None)
    }

    /// Adds one that agents have in their own settings.
    pub fn take_in(&self, draft: Draft, found: &Found, origin: Origin) -> Result<(), Refusal> {
        let _alone = self.alone();
        self.save(draft, Some(found), Some(origin))?;
        // It is about to be taken out where it was: a power cut then mustn't find it in neither place.
        for file in ["keys.json", "tools.json"] {
            loft_config::settle(&self.folder.join(file));
        }
        Ok(())
    }

    /// Adds one that was here before, and whose keys went with it: it is off, and says which the person has to type.
    pub fn save_without_keys(&self, mut draft: Draft) -> Result<(), Refusal> {
        let _alone = self.alone();
        if self.has_tool(draft.id)? {
            return no("It is in the project already.");
        }
        // (What stands for them here is dropped below.)
        for (_, value) in &mut draft.keys {
            *value = Some("typed".into());
        }
        let (mut tool, _) = self.drafted(draft)?;
        tool.is_on = false;
        tool.lacks_keys = true;
        tool.problem = Some(needs_keys(&tool.key_names));
        let mut tools = self.read_tools()?;
        tools.tools.push(tool);
        self.save_tools(&tools)
    }

    fn save(
        &self,
        draft: Draft,
        found: Option<&Found>,
        origin: Option<Origin>,
    ) -> Result<Option<String>, Refusal> {
        let (mut tool, keys) = self.drafted(draft)?;
        tool.origin = origin.or(tool.origin);
        if let Some(found) = found {
            tool.note(found);
        }
        let mut kept = self.read_kept()?;
        let old = kept.keys.remove(&tool.id);
        let gone = match &tool.sign_in {
            Some(sign_in) if sign_in.is_done => None,
            _ => kept.sign_ins.remove(&tool.id),
        };
        let is_changed = old.unwrap_or_default() != keys || gone.is_some();
        if !keys.is_empty() {
            kept.keys.insert(tool.id, keys);
        }
        // The keys first: a tool in the list always has its own.
        if is_changed {
            self.save_kept(&kept)?;
        }
        let mut tools = self.read_tools()?;
        match tools.tools.iter_mut().find(|old| old.id == tool.id) {
            Some(old) => *old = tool,
            None => tools.tools.push(tool),
        }
        self.save_tools(&tools)?;
        Ok(gone)
    }

    /// Changes one that is there. Whether it did.
    fn edit_tool(&self, id: Uuid, change: impl FnOnce(&mut Tool)) -> Result<bool, Refusal> {
        let mut tools = self.read_tools()?;
        let Some(tool) = tools.tools.iter_mut().find(|tool| tool.id == id) else {
            return no(GONE);
        };
        let before = tool.clone();
        change(tool);
        let is_changed = *tool != before;
        if is_changed {
            self.save_tools(&tools)?;
        }
        Ok(is_changed)
    }

    pub fn turn_tool(&self, id: Uuid, is_on: bool) -> Result<bool, Refusal> {
        let _alone = self.alone();
        let tool = self.tool(id)?;
        if tool.plugin.is_some() {
            return no(OF_PLUGIN);
        }
        if is_on && tool.lacks_keys {
            return no(needs_keys(&tool.key_names));
        }
        self.edit_tool(id, |tool| tool.is_on = is_on)
    }

    /// What a check of `checked`, or a chat that started it, found. Nothing is noted of one that was changed meanwhile.
    pub fn note_tool(&self, checked: &Tool, found: &Found) -> Result<bool, Refusal> {
        let _alone = self.alone();
        self.edit_tool(checked.id, |tool| {
            if tool.is_as(checked) {
                tool.note(found);
            }
        })
    }

    /// Takes it out, with its keys. The last one can be put back until Aere ends. `None`: it was gone already.
    pub fn remove_tool(&self, id: Uuid) -> Result<Option<TakenOut>, Refusal> {
        let _alone = self.alone();
        let mut tools = self.read_tools()?;
        let Some(at) = tools.tools.iter().position(|tool| tool.id == id) else {
            return Ok(None);
        };
        if tools.tools[at].plugin.is_some() {
            return no(OF_PLUGIN);
        }
        let tool = tools.tools.remove(at);
        let mut kept = self.read_kept()?;
        let (keys, sign_in) = (kept.keys.remove(&id), kept.sign_ins.remove(&id));
        self.save_tools(&tools)?;
        if keys.is_some() || sign_in.is_some() {
            self.save_kept(&kept)?;
        }
        static TIMES: AtomicU64 = AtomicU64::new(0);
        let time = TIMES.fetch_add(1, Ordering::Relaxed);
        let last = Last {
            time,
            at,
            tool,
            keys,
            sign_in,
        };
        let mut taken = self.taken.0.lock().unwrap_or_else(PoisonError::into_inner);
        let before = taken.insert(self.folder.clone(), last);
        let gone = before.and_then(|before| before.sign_in);
        Ok(Some(TakenOut { time, gone }))
    }

    /// It went back to where it came from: it goes for good, and gives back its sign-in, for whoever tells its service. Not if it isn't `was` with
    /// `keys` any more: that one didn't go back.
    pub fn give_back(&self, was: &Tool, keys: &Keys) -> Result<Option<String>, Refusal> {
        let _alone = self.alone();
        let now = self.tool(was.id)?;
        let what = |tool: &Tool| {
            (
                tool.name.clone(),
                tool.target.clone(),
                tool.key_names.clone(),
            )
        };
        if what(&now) != what(was) || self.keys_of(was.id)? != *keys {
            return no("It was changed just now. Try again.");
        }
        self.goes(was.id)
    }

    /// It never quite left where it came from: it goes, as above.
    pub fn give_away(&self, id: Uuid) -> Result<Option<String>, Refusal> {
        let _alone = self.alone();
        self.goes(id)
    }

    fn goes(&self, id: Uuid) -> Result<Option<String>, Refusal> {
        let mut tools = self.read_tools()?;
        let mut kept = self.read_kept()?;
        let before = tools.tools.len();
        tools.tools.retain(|tool| tool.id != id);
        if tools.tools.len() != before {
            self.save_tools(&tools)?;
        }
        let (keys, sign_in) = (kept.keys.remove(&id), kept.sign_ins.remove(&id));
        if keys.is_some() || sign_in.is_some() {
            self.save_kept(&kept)?;
        }
        Ok(sign_in)
    }

    /// Whether it is among them. An error: that can't be told.
    pub fn has_tool(&self, id: Uuid) -> Result<bool, Refusal> {
        Ok(self.read_tools()?.tools.iter().any(|tool| tool.id == id))
    }

    /// Only these agents don't have it any more.
    pub fn note_origin(&self, id: Uuid, agents: Vec<String>) -> Result<bool, Refusal> {
        let _alone = self.alone();
        self.edit_tool(id, |tool| {
            if let Some(origin) = &mut tool.origin {
                origin.agents = agents;
            }
        })
    }

    pub fn put_tool_back(&self, id: Uuid) -> Result<(), Refusal> {
        let _alone = self.alone();
        let mut tools = self.read_tools()?;
        if tools.tools.iter().any(|tool| tool.id == id) {
            return Ok(());
        }
        let mut taken = self.taken.0.lock().unwrap_or_else(PoisonError::into_inner);
        let Some(last) = taken.get(&self.folder).filter(|last| last.tool.id == id) else {
            return no("It can’t be put back any more. Add it again.");
        };
        if tools
            .tools
            .iter()
            .filter(|tool| tool.plugin.is_none())
            .count()
            >= MAX_TOOLS
        {
            return no("Another tool took its place.");
        }
        let mut kept = self.read_kept()?;
        (last.keys.iter()).for_each(|keys| drop(kept.keys.insert(id, keys.clone())));
        (last.sign_in.iter()).for_each(|one| drop(kept.sign_ins.insert(id, one.clone())));
        if last.keys.is_some() || last.sign_in.is_some() {
            self.save_kept(&kept)?;
        }
        tools
            .tools
            .insert(last.at.min(tools.tools.len()), last.tool.clone());
        self.save_tools(&tools)?;
        taken.remove(&self.folder);
        Ok(())
    }

    /// What was taken out at that time can't be put back any more: its keys are forgotten for good. Gives back its sign-in, for whoever
    /// tells its service.
    pub fn let_go(&self, time: u64) -> Option<String> {
        let mut taken = self.taken.0.lock().unwrap_or_else(PoisonError::into_inner);
        (taken.get(&self.folder)).filter(|last| last.time == time)?;
        taken.remove(&self.folder)?.sign_in
    }

    /// Every sign-in there is, of a project that goes: also of the tool that could be put back.
    pub fn all_sign_ins(&self) -> Vec<String> {
        let kept = self.read_kept().unwrap_or_default().sign_ins;
        let taken = self.taken.0.lock().unwrap_or_else(PoisonError::into_inner);
        let last = taken
            .get(&self.folder)
            .and_then(|last| last.sign_in.clone());
        let last = last.into_iter().chain(self.taken_sign_ins());
        kept.into_values().chain(last).collect()
    }

    /// The person's sign-in to a tool, as [`Self::keep_sign_in`] was given it.
    pub fn sign_in_of(&self, id: Uuid) -> Result<Option<String>, Refusal> {
        Ok(self.read_kept()?.sign_ins.remove(&id))
    }

    /// Keeps the person's sign-in to `made_for`, if that is still the same. `false`: it isn't, and nothing is kept.
    pub fn keep_sign_in(&self, made_for: &Tool, sign_in: &str) -> Result<bool, Refusal> {
        let _alone = self.alone();
        let now = self.tool(made_for.id).ok();
        if now.is_none_or(|now| now.target != made_for.target) {
            return Ok(false);
        }
        let mut kept = self.read_kept()?;
        kept.sign_ins.insert(made_for.id, sign_in.to_owned());
        self.save_kept(&kept)?;
        self.edit_tool(made_for.id, |tool| {
            let said = tool.sign_in.take().map(|sign_in| sign_in.said);
            tool.sign_in = Some(SignIn {
                is_done: true,
                is_wanted: false,
                said: Wanted {
                    more: false,
                    ..said.unwrap_or_default()
                },
            });
            tool.problem = None;
            tool.starts_clear_problem = false;
        })?;
        Ok(true)
    }

    /// The same sign-in, renewed. `false`: the person signed out, or in as somebody else, since `old` was read.
    pub fn renew_sign_in(&self, id: Uuid, old: &str, new: &str) -> Result<bool, Refusal> {
        let _alone = self.alone();
        let mut kept = self.read_kept()?;
        if kept.sign_ins.get(&id).map(String::as_str) != Some(old) {
            return Ok(false);
        }
        kept.sign_ins.insert(id, new.to_owned());
        self.save_kept(&kept)?;
        self.edit_tool(id, |tool| {
            if let Some(sign_in) = &mut tool.sign_in
                && !sign_in.said.more
            {
                sign_in.is_wanted = false;
            }
        })?;
        Ok(true)
    }

    /// Forgets the sign-in (only `if_it_is` that one, if given), and gives it back.
    pub fn drop_sign_in(
        &self,
        id: Uuid,
        if_it_is: Option<&str>,
    ) -> Result<Option<String>, Refusal> {
        let _alone = self.alone();
        let mut kept = self.read_kept()?;
        if if_it_is.is_some() && kept.sign_ins.get(&id).map(String::as_str) != if_it_is {
            return Ok(None);
        }
        let old = kept.sign_ins.remove(&id);
        if old.is_some() {
            self.save_kept(&kept)?;
        }
        let edited = self.edit_tool(id, |tool| {
            if let Some(sign_in) = &mut tool.sign_in {
                (sign_in.is_done, sign_in.is_wanted, sign_in.said.more) = (false, true, false);
            }
        });
        // (It may be gone already.)
        edited.map(|_| old.clone()).or(Ok(old))
    }

    /// It can't be signed in to: `why` says what to do instead. (One that the person is signed in to stays so.)
    pub fn note_no_sign_in(&self, id: Uuid, why: &str) -> Result<bool, Refusal> {
        let _alone = self.alone();
        self.edit_tool(id, |tool| {
            if tool.sign_in.as_ref().is_some_and(|sign_in| sign_in.is_done) {
                return;
            }
            tool.sign_in = None;
            tool.problem = Some(why.to_owned());
            tool.starts_clear_problem = true;
        })
    }

    /// Its other keeper is told what goes when the project does.
    pub(crate) fn forget_taken(&self) {
        let mut taken = self.taken.0.lock().unwrap_or_else(PoisonError::into_inner);
        taken.remove(&self.folder);
    }
}

/// What is known of a tool since it was last tried.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Found {
    /// It works, with so many tools.
    Works(u32),
    /// A chat starts it.
    Starts,
    /// Why it doesn't. `is_known_at_start`: a start that gets further shows that it is over.
    Fails {
        why: String,
        is_known_at_start: bool,
    },
    /// It wants the person to sign in. `why`: it doesn't open without.
    Wants { wanted: Wanted, why: Option<String> },
}

impl Tool {
    pub fn note(&mut self, found: &Found) {
        match found {
            Found::Works(count) => {
                // (It started without the sign-in it couldn't start without before.)
                match &mut self.sign_in {
                    Some(sign_in) if !sign_in.is_done && self.problem.is_some() => {
                        self.sign_in = None;
                    }
                    Some(sign_in) if sign_in.is_done && !sign_in.said.more => {
                        sign_in.is_wanted = false;
                    }
                    _ => {}
                }
                self.tool_count = Some(*count);
                (self.problem, self.starts_clear_problem) = (None, false);
            }
            Found::Starts => {
                let is_wanted = self
                    .sign_in
                    .as_ref()
                    .is_some_and(|sign_in| sign_in.is_wanted);
                if self.starts_clear_problem && !is_wanted {
                    (self.problem, self.starts_clear_problem) = (None, false);
                }
            }
            Found::Fails {
                why,
                is_known_at_start,
            } => {
                self.problem = Some(why.clone());
                self.starts_clear_problem = *is_known_at_start;
            }
            Found::Wants { wanted, why } if self.is_web() => {
                let before = self.sign_in.take().unwrap_or_default();
                self.sign_in = Some(SignIn {
                    is_done: before.is_done,
                    is_wanted: true,
                    said: Wanted {
                        metadata: wanted.metadata.clone().or(before.said.metadata),
                        scope: wanted.scope.clone().or(before.said.scope),
                        more: wanted.more,
                    },
                });
                if let Some(why) = why {
                    self.problem = Some(why.clone());
                    self.starts_clear_problem = true;
                }
            }
            Found::Wants { .. } => {}
        }
    }
}
