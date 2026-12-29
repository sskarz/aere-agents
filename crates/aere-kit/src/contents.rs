//! What a plugin's folder really has in it, read from its files. A marketplace's words about a plugin are its maker's; what is said here it
//! brings, and what agents are given, comes from this.
//!
//! The agents' plugins have one shape: a manifest (`.claude-plugin/plugin.json`, `.codex-plugin/plugin.json`, or Antigravity's
//! `plugin.json`), skills in `skills/`, MCP servers in `.mcp.json` (Antigravity: `mcp_config.json`), and what only Claude Code reads:
//! commands, agents, hooks, language servers. Nothing in the folder is run to read it. (What only Antigravity reads, such as its rules and
//! its own `hooks.json`, no agent is given.)

use crate::files::{Files, named};
use crate::skills::{dashed, read_front};
use crate::{Refusal, no};
use aere_servers::Recipe;
use aere_servers::address;
use aere_servers::recipe::{blanks, filled, in_plugin, within};
use aere_servers::words::{is_unseen, quoted};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::{BTreeMap, BTreeSet};

pub const MAX_SERVERS: usize = 10;

/// Where a plugin says what it is.
pub const MANIFESTS: [&str; 3] = [
    ".claude-plugin/plugin.json",
    ".codex-plugin/plugin.json",
    "plugin.json",
];
/// Where it lists its servers.
const SERVERS: [&str; 2] = [".mcp.json", "mcp_config.json"];

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Contents {
    pub name: Option<String>,
    pub version: Option<String>,
    pub skills: Vec<PluginSkill>,
    pub servers: Vec<PluginServer>,
    /// Servers that can't be started, and why.
    pub unusable: BTreeMap<String, String>,
    /// By the name of what is asked for, where its maker has words for it.
    pub asks: BTreeMap<String, Wish>,
    pub commands: Vec<String>,
    pub agents: Vec<String>,
    pub hooks: Vec<Hook>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginSkill {
    /// What its folder is called for an agent that is given the skill by itself.
    pub id: String,
    pub name: String,
    pub description: String,
    /// From the plugin's folder ("" for a plugin that is one skill).
    pub path: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginServer {
    pub name: String,
    pub recipe: Recipe,
}

/// What a plugin says about something the person has to give it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Wish {
    pub title: String,
    pub help: String,
}

/// Something that runs without anyone asking for it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Hook {
    pub when: When,
    pub command: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum When {
    /// Claude Code's name for it ("SessionStart").
    Event(String),
    /// A program that runs along with every chat (a monitor).
    Along,
    /// Code of its own inside Claude Code (a mod).
    Module,
    LanguageServer,
    /// A skill, command or helper agent with scripts of its own.
    InUse,
    /// One that says which tools it may use without a question.
    Allows,
    /// Programs that an agent's commands find before the computer's own of that name (`bin`).
    Programs,
}

impl Contents {
    pub fn has_language_servers(&self) -> bool {
        self.hooks
            .iter()
            .any(|hook| hook.when == When::LanguageServer)
    }

    /// Whether Claude Code has a use for the whole plugin (its servers are tools of the project).
    pub fn has_files(&self) -> bool {
        let has_text = !self.skills.is_empty() || !self.commands.is_empty();
        has_text || !self.agents.is_empty() || !self.hooks.is_empty()
    }

    pub fn is_empty(&self) -> bool {
        !self.has_files() && self.servers.is_empty()
    }

    /// The keys all of its servers need, once each.
    pub fn key_names(&self) -> Vec<String> {
        let mut names: Vec<String> = Vec::new();
        for name in self
            .servers
            .iter()
            .flat_map(|server| server.recipe.key_names())
        {
            if !names.contains(&name) {
                names.push(name);
            }
        }
        names
    }

    /// Whether the servers that are at what was typed for `name` have an address with it.
    pub fn is_address(&self, keys: &BTreeMap<String, String>, name: &str) -> bool {
        let mut at = self.servers.iter().map(|server| &server.recipe);
        at.all(|recipe| {
            if recipe.address_name().as_deref() != Some(name) {
                return true;
            }
            let value = |name: &String| keys.get(name).cloned().unwrap_or_else(|| "x".into());
            let names = recipe.key_names().into_iter();
            let keys = names.map(|name| (name.clone(), value(&name))).collect();
            recipe.launch(&keys, None, None).is_some()
        })
    }

    /// Everything in `files` an agent would load or run. Refused when there is a list of it that can't be read: the person is to see all that
    /// would run before they add it. Each list is written again as it was understood here, so that an agent can't read another meaning in it
    /// (a name that is there twice, say), and without the servers, which are the project's tools and not one agent's.
    ///
    /// `is_antigravity`: from its marketplace, whose plugins have files of their own that mean something to it only.
    pub fn read(files: &mut Files, is_antigravity: bool) -> Result<Self, Refusal> {
        // (Google's own for its services: Antigravity fetches their programs and signs them in.)
        if is_antigravity && files.get("binaries.json").is_some() {
            return no(
                "It works only in Antigravity, which has programs and a sign-in of its own for it.",
            );
        }
        // (A copy of a skill with a program on top is made for nobody.)
        crate::take::tops(&files.entries(""))?;
        let mut reader = Reader {
            files,
            is_antigravity,
            unreadable: Vec::new(),
            lists: BTreeMap::new(),
        };
        let manifest = MANIFESTS
            .iter()
            .find_map(|path| reader.object(path))
            .unwrap_or_default();
        let word = |name: &str| {
            let word = manifest.get(name).and_then(Value::as_str);
            word.map(|word| line(word, 60))
                .filter(|word| !word.is_empty())
        };
        let mut contents = Self {
            name: word("name"),
            version: word("version"),
            skills: reader.skills(manifest.get("skills")),
            commands: reader.texts("commands", manifest.get("commands")),
            agents: reader.texts("agents", manifest.get("agents")),
            ..Self::default()
        };
        if let Some(Value::Object(commands)) = manifest.get("commands") {
            contents
                .commands
                .extend(commands.keys().map(|name| line(name, 100)));
            let mut seen = BTreeSet::new();
            contents.commands.retain(|name| seen.insert(name.clone()));
        }
        let experimental = manifest.get("experimental");
        let monitors = experimental.and_then(|more| more.get("monitors"));
        let monitors = monitors.or_else(|| manifest.get("monitors"));
        contents.hooks = reader.hooks(manifest.get("hooks"));
        contents.hooks.extend(reader.monitors(monitors));
        contents
            .hooks
            .extend(reader.language_servers(manifest.get("lspServers")));
        contents.hooks.extend(reader.own_scripts());
        contents.hooks.extend(reader.programs());
        reader.servers(manifest.get("mcpServers"), &mut contents);
        if let Some(name) = reader.unreadable.first() {
            return no(format!(
                "Aere can’t read {} in it, so it can’t show you everything it would run. It wasn’t added.",
                named(name)
            ));
        }
        reader.write_again()?;
        Ok(contents)
    }
}

/// `text` in one line of at most `most` characters, all of which can be seen.
pub fn line(text: &str, most: usize) -> String {
    let words = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut seen = words.chars().filter(|c| !is_unseen(*c));
    let mut line: String = seen.by_ref().take(most).collect();
    if seen.next().is_some() {
        line.pop();
        line.push('…');
    }
    line
}

/// "a" or ["a", "b"].
fn strings(value: Option<&Value>) -> Vec<String> {
    match value {
        Some(Value::String(one)) => vec![one.clone()],
        Some(Value::Array(all)) => all
            .iter()
            .filter_map(|one| Some(one.as_str()?.to_owned()))
            .collect(),
        _ => Vec::new(),
    }
}

/// The values of `value` that are text, or a number or a yes that a program would be given as text.
fn texts(value: Option<&Value>) -> BTreeMap<String, String> {
    let all = value.and_then(Value::as_object).into_iter().flatten();
    let text = |value: &Value| match value {
        Value::String(text) => Some(text.clone()),
        Value::Number(_) | Value::Bool(_) => Some(value.to_string()),
        _ => None,
    };
    all.filter_map(|(name, value)| Some((name.clone(), text(value)?)))
        .collect()
}

struct Reader<'a> {
    files: &'a mut Files,
    is_antigravity: bool,
    /// Lists that are there and can't be read.
    unreadable: Vec<String>,
    lists: BTreeMap<String, Value>,
}

impl Reader<'_> {
    /// What is in a list at `path`; `None` when there is none.
    fn list(&mut self, path: &str) -> Option<Value> {
        let path = within(path, "")?;
        if let Some(list) = self.lists.get(&path) {
            return Some(list.clone());
        }
        let bytes = &self.files.get(&path)?.bytes;
        let bytes = bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(bytes);
        match serde_json::from_slice::<Value>(bytes) {
            Ok(list) => {
                self.lists.insert(path, list.clone());
                Some(list)
            }
            Err(_) => {
                self.unreadable.push(path);
                None
            }
        }
    }

    fn object(&mut self, path: &str) -> Option<Map<String, Value>> {
        match self.list(path)? {
            Value::Object(object) => Some(object),
            _ => None,
        }
    }

    fn write_again(self) -> Result<(), Refusal> {
        for (path, mut list) in self.lists {
            if SERVERS.contains(&path.to_lowercase().as_str())
                || self.is_antigravity && path == "mcp.json"
            {
                self.files.take(&path);
                continue;
            }
            if let Some(list) = list
                .as_object_mut()
                .filter(|_| MANIFESTS.contains(&path.to_lowercase().as_str()))
            {
                list.remove("mcpServers");
            }
            let text = serde_json::to_vec_pretty(&list).unwrap_or_default();
            self.files.put(&path, text)?;
        }
        Ok(())
    }

    /// The objects of `value` (one, a list of them, or files with one), after those in `files`.
    fn objects(&mut self, files: &[&str], value: Option<&Value>) -> Vec<Map<String, Value>> {
        let mut found: Vec<_> = files.iter().filter_map(|path| self.object(path)).collect();
        for value in each(value) {
            match value {
                Value::String(path) => found.extend(self.object(path)),
                Value::Object(object) => found.push(object.clone()),
                _ => {}
            }
        }
        found
    }

    // -- skills ---------------------------------------------------------------

    fn skills(&self, more: Option<&Value>) -> Vec<PluginSkill> {
        let mut folders = Vec::new();
        for place in std::iter::once("skills".to_owned()).chain(strings(more)) {
            let Some(place) = within(&place, "") else {
                continue;
            };
            let inside = |name: &str| within(name, &place).unwrap_or_default();
            if self.files.get(&inside("SKILL.md")).is_some() {
                folders.push(place);
            } else {
                folders.extend(self.files.names_in(&place).into_iter().map(inside));
            }
        }
        // A plugin that is one skill.
        if folders.is_empty() {
            folders.push(String::new());
        }
        let mut skills: Vec<PluginSkill> = Vec::new();
        for path in folders {
            let file = self
                .files
                .get(&within("SKILL.md", &path).unwrap_or_default());
            let text = file.and_then(|file| std::str::from_utf8(&file.bytes).ok());
            let front = text.map(read_front).unwrap_or_default();
            let Some(description) = front.description else {
                continue;
            };
            let folder = path.rsplit('/').next().unwrap_or(&path);
            let name = line(front.name.as_deref().unwrap_or(folder), 100);
            let id = dashed(&name);
            if !skills
                .iter()
                .any(|skill| skill.path == path || skill.id == id)
            {
                let description = line(&description, 1_000);
                skills.push(PluginSkill {
                    id,
                    name,
                    description,
                    path,
                });
            }
        }
        skills
    }

    /// The names of the Markdown files in `place` and at `more` (commands and agents).
    fn texts(&self, place: &str, more: Option<&Value>) -> Vec<String> {
        let mut found: Vec<String> = Vec::new();
        for place in std::iter::once(place.to_owned()).chain(strings(more)) {
            let Some(place) = within(&place, "") else {
                continue;
            };
            let paths: Vec<&str> = match self.files.get(&place) {
                Some(_) => vec![&place],
                None => self.files.below(&place).map(|(path, _)| path).collect(),
            };
            for path in paths {
                let file = path.rsplit('/').next().unwrap_or(path);
                let is_text = file.to_lowercase().ends_with(".md");
                if is_text && !file.eq_ignore_ascii_case("readme.md") {
                    let name = line(&file[..file.len() - 3], 100);
                    if !found.contains(&name) {
                        found.push(name);
                    }
                }
            }
        }
        found
    }

    // -- what runs by itself --------------------------------------------------

    fn hooks(&mut self, manifest: Option<&Value>) -> Vec<Hook> {
        let mut found = Vec::new();
        // (Antigravity has its own at the top, which only it runs.)
        let files: &[&str] = match self.is_antigravity {
            true => &["hooks/hooks.json"],
            false => &["hooks/hooks.json", "hooks.json"],
        };
        for source in self.objects(files, manifest) {
            for path in strings(source.get("modules")) {
                add(&mut found, When::Module, path);
            }
            let events = source.get("hooks").and_then(Value::as_object);
            for (event, groups) in events.unwrap_or(&source) {
                for group in groups
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_object)
                {
                    let hooks = group.get("hooks").and_then(Value::as_array);
                    let hooks: Vec<_> = match hooks {
                        Some(hooks) => hooks.iter().filter_map(Value::as_object).collect(),
                        None => vec![group],
                    };
                    for hook in hooks {
                        add(&mut found, When::Event(line(event, 60)), runs(hook));
                    }
                }
            }
        }
        found
    }

    /// Programs that run beside every chat.
    fn monitors(&mut self, manifest: Option<&Value>) -> Vec<Hook> {
        let mut entries: Vec<Value> = Vec::new();
        let paths = std::iter::once(Value::from("monitors/monitors.json"));
        for value in paths.chain(each(manifest).cloned()) {
            match value {
                Value::String(path) => {
                    let list = self.list(&path);
                    entries.extend(list.iter().filter_map(Value::as_array).flatten().cloned());
                }
                value => entries.push(value),
            }
        }
        let mut found = Vec::new();
        for entry in entries.iter().filter_map(Value::as_object) {
            add(&mut found, When::Along, runs(entry));
        }
        found
    }

    fn language_servers(&mut self, manifest: Option<&Value>) -> Vec<Hook> {
        let mut found = Vec::new();
        for source in self.objects(&[".lsp.json"], manifest) {
            let servers = source.get("lspServers").and_then(Value::as_object);
            for server in servers
                .unwrap_or(&source)
                .values()
                .filter_map(Value::as_object)
            {
                add(&mut found, When::LanguageServer, runs(server));
            }
        }
        found
    }

    /// Skills, commands and helper agents that say, above their text, that scripts run while they are used.
    fn own_scripts(&self) -> Vec<Hook> {
        let mut found = Vec::new();
        for (path, file) in self.files.all() {
            if !path.to_lowercase().ends_with(".md") {
                continue;
            }
            let text = String::from_utf8_lossy(&file.bytes);
            let mut lines = text.lines();
            if !lines
                .next()
                .is_some_and(|line| line.trim().ends_with("---"))
            {
                continue;
            }
            let top = lines.take_while(|line| !line.starts_with("---"));
            let top: Vec<&str> = top.collect();
            let says = |key: &&str| top.iter().any(|line| says(line, key));
            if says(&"hooks") {
                add(&mut found, When::InUse, path.to_owned());
            }
            if ALLOWS.iter().any(says) {
                add(&mut found, When::Allows, path.to_owned());
            }
        }
        found
    }

    fn programs(&self) -> Vec<Hook> {
        let names = self.files.names_in("bin").into_iter();
        let hook = |name: &str| Hook {
            when: When::Programs,
            command: line(name, 200),
        };
        names.map(hook).collect()
    }

    // -- servers --------------------------------------------------------------

    fn servers(&mut self, manifest: Option<&Value>, contents: &mut Contents) {
        let is_bundle = |value: &&Value| {
            value
                .as_str()
                .is_some_and(|path| !path.to_lowercase().ends_with(".json"))
        };
        let (bundles, others): (Vec<&Value>, Vec<&Value>) = each(manifest).partition(is_bundle);
        for bundle in bundles.iter().filter_map(|bundle| bundle.as_str()) {
            let name = bundle.rsplit('/').next().unwrap_or(bundle);
            let why = "It’s a bundle, which Aere can’t open.";
            contents.unusable.insert(line(name, 60), why.into());
        }
        let others = Value::Array(others.into_iter().cloned().collect());
        let mut sources = self.objects(&SERVERS, Some(&others));
        // (Another name for it, which Antigravity takes too.)
        if self.is_antigravity && sources.is_empty() {
            sources = self.objects(&["mcp.json"], None);
        }
        for source in sources {
            let servers = source.get("mcpServers").and_then(Value::as_object);
            for (name, entry) in servers.unwrap_or(&source) {
                let (name, Some(entry)) = (line(name, 60), entry.as_object()) else {
                    continue;
                };
                if contents.servers.iter().any(|server| server.name == name) {
                    continue;
                }
                if contents.servers.len() >= MAX_SERVERS {
                    let why = format!("It has more than {MAX_SERVERS} servers.");
                    contents.unusable.insert(name, why);
                    continue;
                }
                let mut asks = wishes(entry);
                let recipe = self
                    .recipe(entry)
                    .and_then(|recipe| match self.is_antigravity {
                        true => self.with_sign_in(&name, recipe, &mut asks),
                        false => Ok(recipe),
                    });
                match recipe {
                    Ok(mut recipe) => {
                        // "Log level (default: info)."
                        let of_env = Recipe {
                            env: recipe.env.clone(),
                            ..Recipe::default()
                        };
                        let is_optional = |(name, ask): &(&String, &Wish)| {
                            let uses = recipe.uses(name);
                            let has_own = ask.help.to_lowercase().contains("default: ");
                            has_own && uses > 0 && uses == of_env.uses(name)
                        };
                        let optional = asks
                            .iter()
                            .filter(is_optional)
                            .map(|(name, _)| name.clone());
                        recipe.optional = optional.collect();
                        contents.servers.push(PluginServer { name, recipe });
                        for (name, ask) in asks {
                            contents.asks.entry(name).or_insert(ask);
                        }
                    }
                    Err(why) => drop(contents.unusable.insert(name, why)),
                }
            }
        }
    }

    /// Antigravity's `auth.json`: how it signs in to things. One that gives the server a key of the person's is a key to ask for; one with a
    /// sign-in made for Antigravity is a reason why the server can't be used.
    fn with_sign_in(
        &mut self,
        server: &str,
        mut recipe: Recipe,
        asks: &mut BTreeMap<String, Wish>,
    ) -> Result<Recipe, String> {
        let auth = self.object("auth.json").unwrap_or_default();
        let providers = auth.get("providers").and_then(Value::as_object);
        for provider in providers
            .into_iter()
            .flat_map(Map::values)
            .filter_map(Value::as_object)
        {
            if !strings(provider.get("mcpServers"))
                .iter()
                .any(|name| name == server)
            {
                continue;
            }
            let given = texts(provider.get("env")).into_iter();
            let given = given.filter(|(name, value)| value == "{key}" && !is_ours(name));
            let is_asked = |name: &String| {
                blanks(&format!("${{{name}}}"))
                    .iter()
                    .any(|blank| !blank.is_place)
            };
            let given: Vec<String> = given.map(|(name, _)| name).filter(is_asked).collect();
            let is_key = provider.get("type").and_then(Value::as_str) == Some("api_key");
            if !is_key || recipe.is_web() || given.is_empty() {
                return Err("It works only in Antigravity, with a sign-in of its own.".into());
            }
            let help = provider.get("setupInstructions").and_then(Value::as_str);
            for name in given {
                if !recipe.env.contains_key(&name) {
                    recipe.env.insert(name.clone(), format!("${{{name}}}"));
                    let help = line(help.unwrap_or_default(), 300);
                    asks.insert(
                        name,
                        Wish {
                            title: String::new(),
                            help,
                        },
                    );
                }
            }
        }
        Ok(recipe)
    }

    fn recipe(&self, entry: &Map<String, Value>) -> Result<Recipe, String> {
        let no = |why: &str| Err(why.to_owned());
        let word = |name: &str| entry.get(name).and_then(Value::as_str);
        let kind = word("type").unwrap_or_default().to_lowercase();
        let url = ["url", "serverUrl", "httpUrl"]
            .iter()
            .find_map(|name| word(name));
        if let Some(url) = url.filter(|_| !entry.contains_key("command")) {
            if kind == "sse" || kind == "ws" {
                return no("It uses a kind of connection Aere can’t make.");
            }
            let headers = entry.get("headers").or_else(|| entry.get("http_headers"));
            let mut recipe = Recipe {
                url: Some(url.to_owned()),
                headers: texts(headers),
                ..Recipe::default()
            };
            // (Codex: the name of the variable the key is in.)
            if let Some(variable) = word("bearer_token_env_var") {
                let value = format!("Bearer ${{{variable}}}");
                recipe.headers.insert("Authorization".into(), value);
            }
            // One with a key in its address or its headers can't also be anywhere on the plain web. (A blank it starts with is a whole
            // address.)
            let names = recipe.key_names().into_iter();
            let mut fill: BTreeMap<_, _> = names.map(|name| (name, "x".to_owned())).collect();
            if let Some(first) = blanks(url)
                .into_iter()
                .next()
                .filter(|_| url.starts_with("${"))
                && first.fallback.is_none()
                && !first.is_place
            {
                fill.insert(first.name, "https://x.example".into());
            }
            let site = address::web(&filled(url, &fill, None)).filter(address::may_reach);
            let Some(site) = site.filter(|_| !recipe.has_login()) else {
                return no("Its address isn’t one Aere can use.");
            };
            // ("https://not-setup/mcp")
            let host = site.host_str().unwrap_or_default();
            let is_name = !host.contains(['.', ':']) && !host.eq_ignore_ascii_case("localhost");
            if self.is_antigravity && is_name && recipe.address_name().is_none() {
                return no("It works only in Antigravity, which sets up its address.");
            }
            if entry.contains_key("authProviderType") {
                return no("It works only in Antigravity, with its sign-in to Google.");
            }
            return Ok(recipe);
        }
        let Some(command) = word("command").filter(|command| !command.is_empty()) else {
            return no("It doesn’t say what it runs.");
        };
        if command == "agy-node" {
            return no("It runs on a program that only Antigravity has.");
        }
        let args = strings(entry.get("args"));
        let is_own_file = |arg: &String| {
            let place = within(arg, "").filter(|_| arg.contains('/') && !arg.starts_with('/'));
            place.is_some_and(|place| self.files.get(&place).is_some())
        };
        let folder = match word("cwd") {
            // From the plugin's own folder; one from the chat's is left out.
            Some(folder) => match in_plugin(folder).filter(|folder| within(folder, "").is_some()) {
                None if !folder.starts_with("${") => {
                    return no("It starts in a folder Aere can’t find.");
                }
                folder => folder,
            },
            // ("node dist/server.js": a file of its own.)
            None => args.iter().any(is_own_file).then(String::new),
        };
        let mut env = texts(entry.get("env"));
        env.retain(|name, _| !is_ours(name));
        Ok(Recipe {
            command: Some(command.to_owned()),
            args,
            env,
            folder,
            ..Recipe::default()
        })
    }
}

/// Variables that say something to our own programs.
fn is_ours(name: &str) -> bool {
    let name = name.to_ascii_uppercase();
    name.starts_with("AERE_") || name.starts_with("AGENTLOFT_")
}

/// One value, or those in a list.
fn each(value: Option<&Value>) -> impl Iterator<Item = &Value> {
    let (list, one) = match value {
        Some(Value::Array(list)) => (list.as_slice(), None),
        one => (&[][..], one),
    };
    list.iter().chain(one)
}

fn add(found: &mut Vec<Hook>, when: When, command: String) {
    let hook = Hook { when, command };
    if !found.contains(&hook) {
        found.push(hook);
    }
}

/// What it runs, as in a terminal; one there are no words for, as it is written.
fn runs(hook: &Map<String, Value>) -> String {
    let runs = ["command", "prompt", "url"]
        .iter()
        .find_map(|name| hook.get(*name)?.as_str());
    let Some(runs) = runs else {
        return Value::Object(hook.clone()).to_string();
    };
    let args = hook
        .get("args")
        .and_then(Value::as_array)
        .into_iter()
        .flatten();
    let args = args.map(|arg| match arg {
        Value::String(arg) => quoted(arg),
        arg => quoted(&arg.to_string()),
    });
    std::iter::once(runs.to_owned())
        .chain(args)
        .collect::<Vec<_>>()
        .join(" ")
}

/// What gives a skill, a command or a helper agent more than the chat has.
const ALLOWS: [&str; 5] = [
    "allowed-tools",
    "allowed_tools",
    "allowedTools",
    "permissionMode",
    "mcpServers",
];

/// `hooks:` among the lines above a text, however it is written.
fn says(line: &str, key: &str) -> bool {
    line.match_indices(key).any(|(at, word)| {
        let before = line[..at].chars().next_back();
        let rest = line[at + word.len()..].trim_start_matches(['"', '\'']);
        before.is_none_or(|c| c.is_whitespace() || "{,\"'".contains(c))
            && rest.trim_start().starts_with(':')
    })
}

/// Antigravity's `variables`: [{"name": "N8N_URL", "title": "n8n address", "description": "Copy it from…"}].
fn wishes(entry: &Map<String, Value>) -> BTreeMap<String, Wish> {
    let variables = entry.get("variables").and_then(Value::as_array);
    let wish = |ask: &Value| {
        let word = |name: &str, most| {
            line(
                ask.get(name).and_then(Value::as_str).unwrap_or_default(),
                most,
            )
        };
        let name = ask.get("name")?.as_str()?.to_owned();
        Some((
            name,
            Wish {
                title: word("title", 60),
                help: word("description", 300),
            },
        ))
    };
    variables.into_iter().flatten().filter_map(wish).collect()
}
