//! What Aere says about a plugin, from what is really in its files: what it brings, what each agent has of it, what it runs, and where its
//! keys go.

use aere_kit::{Contents, When};
use aere_servers::Recipe;
use aere_servers::words::quoted;
use std::collections::{BTreeMap, BTreeSet};

fn count(number: usize, one: &str) -> String {
    match number {
        1 => format!("1 {one}"),
        many => format!("{many} {one}s"),
    }
}

/// "a, b, and c"
fn list(parts: &[String]) -> String {
    match parts {
        [] => String::new(),
        [one] => one.clone(),
        [one, other] => format!("{one} and {other}"),
        [all @ .., last] => format!("{}, and {last}", all.join(", ")),
    }
}

fn capital(text: &str) -> String {
    let mut letters = text.chars();
    let first = letters.next().into_iter().flat_map(char::to_uppercase);
    first.chain(letters).collect()
}

fn once(parts: impl IntoIterator<Item = String>) -> Vec<String> {
    let mut all: Vec<String> = Vec::new();
    for part in parts {
        if !all.contains(&part) {
            all.push(part);
        }
    }
    all
}

/// What only Claude Code has a use for.
fn extras(contents: &Contents) -> Vec<String> {
    let mut parts = Vec::new();
    if !contents.commands.is_empty() {
        parts.push(count(contents.commands.len(), "command"));
    }
    if !contents.agents.is_empty() {
        parts.push(count(contents.agents.len(), "helper agent"));
    }
    if contents.has_language_servers() {
        parts.push("code checking".into());
    }
    parts
}

/// "Tools, 4 skills, and 6 commands"
pub fn brings(contents: &Contents) -> String {
    let mut parts = Vec::new();
    if !contents.servers.is_empty() {
        parts.push("tools".into());
    }
    if !contents.skills.is_empty() {
        parts.push(count(contents.skills.len(), "skill"));
    }
    parts.extend(extras(contents));
    if parts.is_empty() && !contents.hooks.is_empty() {
        parts.push(count(contents.hooks.len(), "script"));
    }
    capital(&list(&parts))
}

/// Each agent, and what it has of the plugin in a project.
pub fn agents(contents: &Contents) -> [(&'static str, String); 4] {
    let mut shared = Vec::new();
    if !contents.servers.is_empty() {
        shared.push("tools".to_owned());
    }
    if !contents.skills.is_empty() {
        shared.push("skills".into());
    }
    let others = match shared.is_empty() {
        true => "Nothing: it is made for Claude Code".to_owned(),
        false => capital(&list(&shared)),
    };
    let has_more = !extras(contents).is_empty() || !contents.hooks.is_empty();
    let claude = if has_more {
        "Everything".into()
    } else {
        others.clone()
    };
    [
        ("Claude Code", claude),
        ("Codex", others.clone()),
        ("Antigravity", others.clone()),
        ("OpenCode", others),
    ]
}

const GIVEN: &str = "the address you give it";

/// What is started: one with a way to it can be anything, whatever its last name says.
fn program(recipe: &Recipe) -> String {
    let program = recipe.command.as_deref().unwrap_or_default();
    // (What looks like more than a name could be read as Aere's own words.)
    let is_name = aere_kit::line(program, 40) == program && !program.contains(' ');
    match is_name && !program.is_empty() && !program.contains(['/', '\\', '$']) {
        true => program.to_owned(),
        false => "a program of its own".into(),
    }
}

/// What a newer version does more by itself, a line each, for the person at their phone.
pub fn more_there(more: &Contents) -> String {
    let places = places_on(more, "that machine");
    let parts = [
        (!places.is_empty()).then_some(places),
        others(more),
        apps(more),
        times(more).map(|times| format!("Runs a script by itself {times}")),
    ];
    let lines = parts.into_iter().flatten();
    let lines = lines.map(|part| aere_kit::line(&part, usize::MAX));
    lines.collect::<Vec<_>>().join("\n")
}

/// Where its tools are: "Connects to mcp.notion.com, runs npx on this computer".
pub fn places(contents: &Contents) -> String {
    places_on(contents, "this computer")
}

fn places_on(contents: &Contents, here: &str) -> String {
    let recipes = || contents.servers.iter().map(|server| &server.recipe);
    let hosts = recipes().filter(|recipe| recipe.is_web());
    let hosts = once(hosts.map(|recipe| recipe.host().unwrap_or_else(|| GIVEN.into())));
    let programs = recipes().filter(|recipe| !recipe.is_web());
    let programs = once(programs.map(program));
    let mut parts = Vec::new();
    if !hosts.is_empty() {
        parts.push(format!("connects to {}", list(&hosts)));
    }
    if !programs.is_empty() {
        parts.push(format!("runs {} on {here}", list(&programs)));
    }
    capital(&parts.join(", "))
}

/// When its scripts run by themselves: "In Claude Code chats of this project, when a chat starts." `None`: it has none.
pub fn scripts(contents: &Contents) -> Option<String> {
    times(contents).map(|times| format!("In Claude Code chats of this project, {times}."))
}

/// All of it in a few words: "connects to mcp.notion.com, runs a script by itself when a chat starts"
pub fn by_itself(contents: &Contents) -> String {
    let mut places = places(contents);
    if let Some(first) = places.get_mut(..1) {
        first.make_ascii_lowercase();
    }
    let names: Vec<String> = contents.unusable.keys().cloned().collect();
    let parts = [
        (!places.is_empty()).then_some(places),
        (!names.is_empty()).then(|| format!("starts {}", list(&names))),
        times(contents).map(|times| format!("runs a script by itself {times}")),
    ];
    parts.into_iter().flatten().collect::<Vec<_>>().join(", ")
}

/// "when a chat starts and before the agent does something"
pub fn times(contents: &Contents) -> Option<String> {
    if contents.hooks.is_empty() {
        return None;
    }
    let times = contents.hooks.iter().map(|hook| match &hook.when {
        When::Along | When::Module | When::Style => "all the time a chat is open",
        When::LanguageServer => "when the agent works on code",
        When::InUse => "while one of its skills, commands or helper agents is used",
        When::Before => "when one of its skills or commands is used",
        When::Allows => {
            "without asking you while one of its skills, commands or helper agents is used"
        }
        When::Programs => "when the agent runs a command by one of its names",
        When::Workflow => "when the agent starts one of its workflows",
        When::Fetched => "when Antigravity fetches programs for it",
        When::Connecting => "when its tools are connected to",
        When::StatusLine => "while a helper agent works",
        When::Adds => "with other plugins it adds",
        When::Elsewhere | When::Unknown => "in ways Aere can’t show you",
        When::Event(event) => match event.as_str() {
            "SessionStart" => "when a chat starts",
            "SessionEnd" => "when a chat ends",
            "UserPromptSubmit" => "when you send a message",
            "PreToolUse" => "before the agent does something",
            "PostToolUse" => "after the agent does something",
            "Stop" => "when the agent finishes",
            "SubagentStop" => "when a helper agent finishes",
            "PreCompact" => "before a long chat is shortened",
            "Notification" => "when the agent needs you",
            _ => "at other times",
        },
    });
    let times = once(times.map(str::to_owned));
    Some(list(&times))
}

/// The servers only the agent itself can start: "Also starts maps and search".
pub fn others(contents: &Contents) -> Option<String> {
    let names: Vec<String> = contents.unusable.keys().cloned().collect();
    (!names.is_empty()).then(|| format!("Also starts {}", list(&names)))
}

/// "Uses github and slack from ChatGPT"
pub fn apps(contents: &Contents) -> Option<String> {
    let has_some = !contents.apps.is_empty();
    has_some.then(|| format!("Uses {} from ChatGPT", list(&contents.apps)))
}

/// How one of its servers is started, or where it is, with everything that is said to it: "KEY=${KEY} npx -y notes, in app".
fn starts(recipe: &Recipe) -> String {
    if recipe.is_web() {
        let headers = recipe.headers.iter();
        let headers = headers.map(|(name, value)| format!(", {name}: {value}"));
        return recipe.target() + &headers.collect::<String>();
    }
    let vars = recipe.env.iter();
    let vars = vars.map(|(name, value)| format!("{name}={} ", quoted(value)));
    let folder = recipe.folder.as_ref().filter(|folder| !folder.is_empty());
    let folder = folder.map(|folder| format!(", in {}", quoted(folder)));
    vars.collect::<String>() + &recipe.target() + &folder.unwrap_or_default()
}

/// All of it, one each: "Tools: npx -y notes", "SessionStart: node start.js".
pub fn runs(contents: &Contents) -> Vec<String> {
    let servers = contents.servers.iter();
    let servers = servers.map(|server| format!("Tools: {}", starts(&server.recipe)));
    let runs = contents.hooks.iter().map(|hook| {
        let when = match &hook.when {
            When::Along => "Beside every chat",
            When::Module => "Inside Claude Code",
            When::LanguageServer => "Code checking",
            When::InUse => "Scripts of its own, in",
            When::Before => "A command that runs first, in",
            When::Allows => "What it may do without asking, in",
            When::Programs => "A command called",
            When::Workflow => "A workflow, in",
            When::Style => "How the agent answers, in",
            When::Fetched => "Programs Antigravity fetches",
            When::Connecting => "To connect",
            When::StatusLine => "Beside a helper agent",
            When::Adds => "Also adds",
            When::Elsewhere => "Something outside of it",
            When::Unknown => "What Aere doesn’t know",
            When::Event(event) => event,
        };
        format!("{when}: {}", hook.command)
    });
    let others = contents.unusable.iter();
    let others = others.map(|(name, text)| format!("Also starts {name}: {text}"));
    servers.chain(others).chain(runs).collect()
}

/// Something the person has to give a plugin, as it is asked for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Asked {
    pub name: String,
    /// Its maker's word for it, or its name.
    pub title: String,
    /// What Aere knows, then its maker's words, as theirs: "Only api.example.com gets it. Its maker says: “Create one in Settings.”"
    pub help: String,
    /// It is where its server is, and nothing else: not a key.
    pub is_address: bool,
    /// Everything that would be given it can do without.
    pub is_optional: bool,
}

pub fn asked(contents: &Contents) -> Vec<Asked> {
    let of = |name: String| {
        let users = || {
            let all = contents.servers.iter().map(|server| &server.recipe);
            all.filter(|recipe| recipe.key_names().contains(&name))
        };
        let is_place = |recipe: &Recipe| {
            recipe.address_name().as_ref() == Some(&name) && recipe.uses(&name) == 1
        };
        let is_address = users().next().is_some() && users().all(is_place);
        let is_optional = users().all(|recipe| recipe.optional.contains(&name));
        let wish = contents.asks.get(&name);
        let mut help: Vec<String> = Vec::new();
        help.push(match is_address {
            true => "Its tools are there.".into(),
            false => used(contents, &name),
        });
        if is_optional {
            help.push("You can leave it empty.".into());
        }
        let says = wish.map(|wish| wish.help.as_str());
        let says = says.filter(|says| !says.is_empty());
        help.extend(says.map(|says| format!("Its maker says: “{says}”")));
        help.retain(|part| !part.is_empty());
        let title = wish.map(|wish| wish.title.clone());
        let title = title.filter(|title| !title.is_empty());
        Asked {
            title: title.unwrap_or_else(|| name.clone()),
            help: help.join(" "),
            name,
            is_address,
            is_optional,
        }
    };
    contents.key_names().into_iter().map(of).collect()
}

/// Where the key called `name` goes: "Only api.githubcopilot.com gets it."
fn used(contents: &Contents, name: &str) -> String {
    let all = contents.servers.iter().map(|server| &server.recipe);
    let users = all.filter(|recipe| recipe.key_names().iter().any(|own| own == name));
    let users: BTreeSet<String> = users
        .map(|recipe| match recipe.is_web() {
            true => recipe.host().unwrap_or_else(|| GIVEN.into()),
            false => program(recipe),
        })
        .collect();
    match users.is_empty() {
        true => String::new(),
        false => format!("Only {} gets it.", list(&Vec::from_iter(users))),
    }
}

/// Why `keys`, as they were typed, can't be taken, in a sentence. `kept`: the names of those that are there already.
pub fn refuses(
    contents: &Contents,
    keys: &BTreeMap<String, String>,
    kept: &[String],
) -> Option<String> {
    /// (Some are whole certificates.)
    const LONGEST: usize = 8000;
    let asked = asked(contents);
    let title = |name: &str| {
        let ask = asked.iter().find(|ask| ask.name == name);
        ask.map_or(name, |ask| &ask.title).to_owned()
    };
    let is_told = |name: &str| contents.asks.contains_key(name);
    let is_missing = |ask: &&Asked| {
        let is_there = keys.contains_key(&ask.name) || kept.contains(&ask.name);
        !ask.is_optional && !is_there
    };
    if let Some(missing) = asked.iter().find(is_missing) {
        return Some(match is_told(&missing.name) {
            true => format!("{} is still empty.", missing.title),
            false => format!("Paste the key for {}.", missing.name),
        });
    }
    let is_odd = |value: &str| value.len() > LONGEST || value.chars().any(char::is_control);
    if let Some((name, _)) = keys.iter().find(|(_, value)| is_odd(value)) {
        let what = match is_told(name) {
            true => title(name),
            false => format!("The key for {name}"),
        };
        return Some(format!(
            "{what} has a line break or another hidden character in it. Paste it again."
        ));
    }
    let bad = keys.keys().find(|name| !contents.is_address(keys, name))?;
    Some(format!(
        "{} isn’t an address Aere can use. Look at how its maker writes it.",
        title(bad)
    ))
}
