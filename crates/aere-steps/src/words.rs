//! One step in plain words, from what every agent already sends: its own words for a command, else Aere's reading of the tool, the file, the
//! search or the command. A raw command and what follows "?" in an address are never in them. All of it comes from the agent: each text is cut.

use crate::place::place;
use crate::shell;
use serde_json::Value;
use std::borrow::Cow;

/// What sort of tool a step uses.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Command,
    Change,
    Read,
    Search,
    Page,
    Mcp,
    Helper,
    Todo,
    Other,
}

/// A step as its agent told of it.
#[derive(Debug, Clone, Copy)]
pub struct Step<'a> {
    pub kind: Kind,
    pub tool: &'a str,
    pub title: &'a str,
    pub input: &'a Value,
}

/// Steps that are counted together when several run at once.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Group {
    Web,
    Page,
    Read,
    Change,
    Command,
    Script,
    Search,
    Helper,
    Tool,
}

/// "Searching", "the web for", "“ink trails”": `link` goes where there is little room.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Words {
    pub verb: Cow<'static, str>,
    pub link: &'static str,
    pub rest: String,
    pub(crate) group: Group,
    /// The agent hasn't said yet what it is.
    pub(crate) is_vague: bool,
}

/// The longest name on the line, in characters.
const NAME: usize = 160;
/// The longest search.
const QUERY: usize = 60;
/// So much of what an agent sends is looked at, in bytes.
pub(crate) const LOOKED_AT: usize = 4096;

pub(crate) fn beginning(text: &str) -> &str {
    &text[..text.floor_char_boundary(LOOKED_AT)]
}

/// `verb`: as it stands on the line ("Reading").
pub(crate) fn say(verb: &'static str, rest: impl Into<String>, group: Group) -> Words {
    Words {
        verb: verb.into(),
        link: "",
        rest: rest.into(),
        group,
        is_vague: false,
    }
}

impl Words {
    pub(crate) fn link(self, link: &'static str) -> Self {
        Self { link, ..self }
    }

    /// (Cut before it, so that it always stands there.)
    pub(crate) fn and_deleting(self, what: &str) -> Self {
        self.and(&[format!("deleting {what}")])
    }

    /// "files, deleting build and pushing changes".
    pub(crate) fn and(self, also: &[String]) -> Self {
        let Some((last, before)) = also.split_last() else {
            return self;
        };
        let mut rest = one_line(&self.rest, 100);
        for one in before {
            rest += &format!(", {one}");
        }
        Self {
            rest: format!("{rest} and {last}").trim_start().to_owned(),
            ..self
        }
    }

    /// On another machine. Not said twice: the agent's own words may name it.
    fn on(self, machine: &str) -> Self {
        fn words(text: &str) -> Vec<String> {
            let parts = text.split(|c: char| !c.is_alphanumeric());
            parts
                .filter(|part| !part.is_empty())
                .map(str::to_lowercase)
                .collect()
        }
        let machine_words = words(machine);
        if (words(&self.rest).windows(machine_words.len().max(1))).any(|part| part == machine_words)
        {
            return self;
        }
        let rest = format!("{} on {machine}", one_line(&self.rest, NAME));
        Self {
            rest: rest.trim_start().to_owned(),
            ..self
        }
    }

    fn vague(self) -> Self {
        Self {
            is_vague: true,
            ..self
        }
    }
}

pub fn words(step: Step) -> Words {
    let input = |keys: &[&str]| {
        (keys.iter())
            .filter_map(|key| step.input.get(*key)?.as_str())
            .map(|text| one_line(text, LOOKED_AT))
            .find(|text| !text.is_empty())
    };
    let title = one_line(step.title, LOOKED_AT);
    // What the title says besides the tool's name.
    let named = Some(&title)
        .filter(|title| !title.is_empty() && !title.eq_ignore_ascii_case(step.tool))
        .cloned();
    match step.kind {
        Kind::Command => {
            let whole = (["command", "cmd", "CommandLine", "command_line"].iter())
                .find_map(|key| step.input.get(*key)?.as_str());
            let line = whole.or(named.as_deref());
            let there = line.and_then(place);
            let command = there.as_ref().map(|(_, command)| &**command).or(line);
            let words = if let Some(own) = input(&["description"]) {
                let words = described(&own, Group::Command);
                match command
                    .and_then(shell::deletion)
                    .filter(|_| !says_it_deletes(&own))
                {
                    Some(what) => words.and_deleting(&what),
                    None => words,
                }
            } else {
                match command {
                    Some("") if there.is_some() => say("Opening", "a shell", Group::Command),
                    Some(command) => shell::words(command),
                    None => say("Running", "a command", Group::Command).vague(),
                }
            };
            match there {
                Some((machine, _)) => words.on(&machine),
                None => words,
            }
        }
        Kind::Change => file(&step, input, named, Group::Change),
        Kind::Read if step.tool == "LS" => say("Listing", "files", Group::Read),
        Kind::Read => file(&step, input, named, Group::Read),
        Kind::Search if !is_web_search(step.tool) => {
            match input(&["pattern", "query", "glob", "regex", "Query"]).or(named) {
                Some(what) => say("Searching", quoted(&what), Group::Search).link("for"),
                None => say("Searching", "files", Group::Search).vague(),
            }
        }
        Kind::Search | Kind::Page => web(&step, input, named),
        Kind::Todo => say("Updating", "its to-do list", Group::Tool),
        Kind::Helper => {
            let own = input(&["description"]).or(named);
            match own.map(|own| described(&own, Group::Helper)) {
                Some(words) if !words.verb.is_empty() => Words {
                    verb: format!("A helper is {}", words.verb.to_lowercase()).into(),
                    ..words
                },
                Some(words) => Words {
                    verb: "A helper:".into(),
                    ..words
                },
                None => say("A helper is", "at work", Group::Helper),
            }
        }
        Kind::Mcp => mcp(&step),
        // (OpenCode) Its web tools come as "other", and it calls MCP tools from code of its own, which comes a moment after the name.
        Kind::Other if is_web_search(step.tool) || step.tool.eq_ignore_ascii_case("webfetch") => {
            web(&step, input, named)
        }
        Kind::Other if step.tool.eq_ignore_ascii_case("execute") => {
            match step.input.get("code").and_then(Value::as_str) {
                Some(code) => script(code),
                None => say("Running", "a script", Group::Script).vague(),
            }
        }
        Kind::Other if step.tool.starts_with("mcp__") => mcp(&step),
        Kind::Other => {
            let tool = one_line(&step.tool.replace('_', " "), NAME);
            if tool.is_empty() || ["tool", "other"].contains(&tool.to_lowercase().as_str()) {
                return say("Using", "a tool", Group::Tool).vague();
            }
            let words = described(&tool, Group::Tool);
            if words.verb.is_empty() {
                say("Using", words.rest, Group::Tool)
            } else {
                words
            }
        }
    }
}

fn file(
    step: &Step,
    input: impl Fn(&[&str]) -> Option<String>,
    named: Option<String>,
    group: Group,
) -> Words {
    let verb = match (group, step.tool.to_lowercase().as_str()) {
        (Group::Read, _) => "Reading",
        (_, "write") => "Writing",
        (_, "delete") => "Deleting",
        (_, "move") => "Moving",
        _ => "Editing",
    };
    let paths = step.input.get("paths").and_then(Value::as_array);
    if let Some(many) = paths.map(Vec::len).filter(|n| *n > 1) {
        return say(verb, format!("{many} files"), group);
    }
    match input(&["file_path", "notebook_path", "path"]).or(named) {
        Some(path) => say(verb, last_part(&path), group),
        None if group == Group::Read => say(verb, "a file", group).vague(),
        None => say(verb, "files", group).vague(),
    }
}

fn is_web_search(tool: &str) -> bool {
    let name: String = (tool.chars().take(40))
        .filter(char::is_ascii_alphabetic)
        .map(|c| c.to_ascii_lowercase())
        .collect();
    name == "websearch" || name.starts_with("exawebsearch")
}

/// A search on the web, or a page of it.
fn web(step: &Step, input: impl Fn(&[&str]) -> Option<String>, named: Option<String>) -> Words {
    let is_search = is_web_search(step.tool);
    let query = input(&["query", "q", "objective"]);
    if let Some(query) = query.or_else(|| named.clone().filter(|_| is_search)) {
        return say("Searching", quoted(&query), Group::Web).link("the web for");
    }
    let address = input(&["url", "Url"]).or(named);
    let page = address.and_then(|text| text.split(' ').find_map(page));
    match page {
        Some(page) => say("Reading", page, Group::Page),
        None if is_search => say("Searching", "the web", Group::Web).vague(),
        None => say("Reading", "a web page", Group::Page).vague(),
    }
}

/// What a server is called. A project's own have a mark at the end that is for agents alone (`aere-kit`): "discord_3f9a" is "Discord". (One that would
/// be called as we are keeps its mark.)
pub fn server(name: &str) -> String {
    let is_mark = |mark: &str| {
        mark.len() == 4 && mark.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
    };
    let is_ours =
        |name: &str| (name.bytes()).all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'z' | b'-'));
    match name.split_once('_') {
        Some((ours, mark))
            if !ours.is_empty()
                && is_ours(ours)
                && is_mark(mark)
                && !ours.starts_with("aere")
                && !ours.starts_with("agentloft") =>
        {
            let words = ours.replace('-', " ");
            words[..1].to_uppercase() + &words[1..]
        }
        _ => name.to_owned(),
    }
}

/// `mcp__linear__list_issues`: "Using linear: list issues". The engine's own tools say what they do: "Listing threads".
fn mcp(step: &Step) -> Words {
    let name = step.tool.strip_prefix("mcp__").unwrap_or(step.tool);
    let (server, tool) = name.split_once("__").unwrap_or(("", name));
    let words = one_line(&tool.replace('_', " "), NAME);
    if words.is_empty() {
        return say("Using", "a tool", Group::Tool).vague();
    }
    if server == "agentloft" {
        let first = words.split(' ').next();
        let what = match first {
            Some("browser") => Some("the browser"),
            Some("device") => Some("a device"),
            Some("automation") => Some("the automations"),
            _ => None,
        };
        if let Some(what) = what {
            return say("Using", what, Group::Tool);
        }
        if words == "secret" {
            let gone = step.input.get("delete").and_then(Value::as_str);
            return match gone.is_some_and(|path| !path.trim().is_empty()) {
                true => say("Deleting", "a secret", Group::Tool),
                false => say("Asking for", "a secret", Group::Tool),
            };
        }
        let own = described(&words, Group::Tool);
        if !own.verb.is_empty() {
            return own;
        }
    }
    let named = if server.is_empty() {
        words
    } else {
        one_line(&format!("{}: {words}", self::server(server)), NAME)
    };
    say("Using", named, Group::Tool)
}

/// Code that calls one tool reads as that tool ("Using linear: list issues"), other code as a script.
fn script(code: &str) -> Words {
    let is_name = |c: char| c.is_ascii_alphanumeric() || c == '_';
    let mut called: Option<String> = None;
    let code = beginning(code);
    for (at, _) in code.match_indices("tools.") {
        if code[..at].ends_with(is_name) {
            continue;
        }
        let rest = &code[at + "tools.".len()..];
        let name = rest.split(|c| !is_name(c) && c != '.').next();
        let Some(name) = name.filter(|name| rest[name.len()..].trim_start().starts_with('('))
        else {
            continue;
        };
        let Some((server, tool)) = name.split_once('.').filter(|(_, tool)| !tool.contains('.'))
        else {
            continue;
        };
        let server = self::server(server);
        let name = one_line(&format!("{server}: {}", tool.replace('_', " ")), NAME);
        if called.as_ref().is_some_and(|before| *before != name) {
            called = None;
            break;
        }
        called = Some(name);
    }
    match called {
        Some(tool) => say("Using", tool, Group::Tool),
        None => say("Running", "a script", Group::Script),
    }
}

/// The agent's own sentence ("Show working tree status"): its first word as something that goes on, when it is a verb Aere knows. Else there is no
/// verb, and the sentence is as it was.
pub(crate) fn described(sentence: &str, group: Group) -> Words {
    let sentence = one_line(&without_addresses(sentence), NAME);
    let (first, rest) = sentence.split_once(' ').unwrap_or((&sentence, ""));
    match going_on(first) {
        Some(verb) => Words {
            verb: verb.into(),
            ..say("", later_verbs(rest), group)
        },
        None => {
            let mut letters = sentence.chars();
            let first = letters.next().map(|c| c.to_uppercase().to_string());
            say("", first.unwrap_or_default() + letters.as_str(), group)
        }
    }
}

/// Verbs a sentence of an agent's often starts with, as something that goes on.
#[rustfmt::skip]
const VERBS: [(&str, &str); 74] = [
    ("add", "Adding"), ("analyze", "Analyzing"), ("apply", "Applying"), ("ask", "Asking"), ("build", "Building"), ("change", "Changing"),
    ("check", "Checking"), ("clean", "Cleaning"), ("clone", "Cloning"), ("close", "Closing"), ("commit", "Committing"), ("compare", "Comparing"),
    ("compile", "Compiling"), ("confirm", "Confirming"), ("copy", "Copying"), ("count", "Counting"), ("create", "Creating"),
    ("delete", "Deleting"), ("download", "Downloading"), ("edit", "Editing"), ("explore", "Exploring"), ("extract", "Extracting"),
    ("fetch", "Fetching"), ("find", "Finding"), ("fix", "Fixing"), ("format", "Formatting"), ("generate", "Generating"), ("get", "Getting"),
    ("inspect", "Inspecting"), ("install", "Installing"), ("kill", "Killing"), ("launch", "Launching"), ("lint", "Linting"),
    ("list", "Listing"), ("load", "Loading"), ("locate", "Locating"), ("look", "Looking"), ("make", "Making"), ("message", "Messaging"),
    ("move", "Moving"), ("open", "Opening"), ("pack", "Packing"), ("print", "Printing"), ("pull", "Pulling"), ("push", "Pushing"),
    ("read", "Reading"), ("remove", "Removing"), ("rename", "Renaming"), ("restart", "Restarting"), ("resume", "Resuming"),
    ("review", "Reviewing"), ("run", "Running"), ("save", "Saving"), ("search", "Searching"), ("send", "Sending"), ("set", "Setting"),
    ("show", "Showing"), ("sleep", "Sleeping"), ("sort", "Sorting"), ("spawn", "Starting"), ("stage", "Staging"), ("start", "Starting"), ("stop", "Stopping"),
    ("switch", "Switching"), ("test", "Testing"), ("try", "Trying"), ("update", "Updating"), ("upgrade", "Upgrading"), ("use", "Using"),
    ("verify", "Verifying"), ("view", "Viewing"), ("wait", "Waiting"), ("watch", "Watching"), ("write", "Writing"),
];

/// "Remove the old build", but not "Check that the working tree is clean".
fn says_it_deletes(sentence: &str) -> bool {
    let sentence = sentence.to_lowercase();
    let words = sentence
        .split(|c: char| !c.is_alphabetic())
        .filter(|word| !word.is_empty());
    let mut before = "";
    words.into_iter().any(|word| {
        let before = std::mem::replace(&mut before, word);
        match word {
            "delete" | "deletes" | "deleting" | "remove" | "removes" | "removing" | "trash"
            | "erase" => true,
            "clean" | "cleans" | "cleaning" => {
                !["is", "are", "be", "was", "stays", "tree", "a", "the", "if"].contains(&before)
            }
            _ => false,
        }
    })
}

/// Verbs that are as often nouns or adjectives.
#[rustfmt::skip]
const OFTEN_NOUNS: [&str; 31] = [
    "open", "set", "list", "test", "check", "use", "view", "watch", "count", "sort", "change", "update", "run", "stop", "start", "build",
    "format", "search", "look", "print", "push", "pull", "review", "load", "fix", "copy", "stage", "pack", "try", "wait", "move",
];

/// From "list", or "Lists" and "Fetches" (OpenCode's style).
fn going_on(word: &str) -> Option<&'static str> {
    let word = word.to_lowercase();
    let known = |base: &str| VERBS.iter().find(|(verb, _)| *verb == base).map(|v| v.1);
    known(&word)
        .or_else(|| known(&(word.strip_suffix("ies")?.to_owned() + "y")))
        .or_else(|| known(word.strip_suffix("es")?))
        .or_else(|| known(word.strip_suffix('s')?))
}

/// "files, show the name and check disk space": each verb that starts a later part of the list goes on, too.
fn later_verbs(rest: &str) -> String {
    let words: Vec<&str> = rest.split(' ').collect();
    let is_and = |word: &str| ["and", "then", "&"].contains(&word.to_lowercase().as_str());
    let said = words.iter().enumerate().map(|(i, word)| {
        let before = (i > 0).then(|| words[i - 1]);
        let and = before.is_some_and(is_and);
        let comma = before.is_some_and(|before| before.ends_with(','))
            || and && i > 1 && words[i - 2].ends_with(',');
        // After a bare "and" one that is as often a noun keeps its form: "disk usage and open ports".
        if !comma && (!and || OFTEN_NOUNS.contains(&word.to_lowercase().as_str())) {
            return Cow::Borrowed(*word);
        }
        let base = VERBS.iter().find(|(verb, _)| *verb == word.to_lowercase());
        base.map_or(Cow::Borrowed(*word), |verb| verb.1.to_lowercase().into())
    });
    said.collect::<Vec<_>>().join(" ")
}

// Text.

/// `text` on one line, at most `limit` characters of it, without what can't be seen.
pub(crate) fn one_line(text: &str, limit: usize) -> String {
    let mut line = String::new();
    let mut length = 0;
    // (A command may be megabytes long.)
    for c in text.chars().take(limit * 8) {
        if is_hidden(c) {
            continue;
        }
        let is_gap = c.is_whitespace() || c.is_control();
        if is_gap && (line.is_empty() || line.ends_with(' ')) {
            continue;
        }
        if length == limit {
            line.truncate(line.trim_end().len());
            line.push('…');
            return line;
        }
        line.push(if is_gap { ' ' } else { c });
        length += 1;
    }
    line.truncate(line.trim_end().len());
    line
}

/// It turns the letters after it around, or shows nothing.
fn is_hidden(c: char) -> bool {
    matches!(c, '\u{ad}' | '\u{34f}' | '\u{61c}' | '\u{115f}' | '\u{1160}' | '\u{180e}' | '\u{200b}'..='\u{200f}'
        | '\u{202a}'..='\u{202e}' | '\u{2060}'..='\u{206f}' | '\u{2800}' | '\u{3164}' | '\u{feff}' | '\u{ffa0}'
        | '\u{fff9}'..='\u{fffb}' | '\u{e0000}'..='\u{e01ef}')
}

pub(crate) fn quoted(text: &str) -> String {
    format!("“{}”", one_line(&without_addresses(text), QUERY))
}

/// "/a/b/File.swift": "File.swift".
pub(crate) fn last_part(path: &str) -> String {
    if path.contains("://") {
        return page(path).unwrap_or_else(|| "a page".to_owned());
    }
    // (An address without its beginning.)
    let path = match path.split_once('?') {
        Some((page, query)) if query.contains('=') => page,
        _ => path,
    };
    let is_slash = |c| c == '/' || c == '\\';
    let name = path.trim_end_matches(is_slash).rsplit(is_slash).next();
    one_line(name.filter(|name| !name.is_empty()).unwrap_or(path), 80)
}

/// An address as a person reads it: "learn.chatgpt.com/docs/agents". Never what may be a key: a name and password before the site, what follows
/// "?" or "#", and a long part of letters and digits.
pub(crate) fn page(address: &str) -> Option<String> {
    let (scheme, rest) = address.split_once("://")?;
    let is_scheme = |c: char| c.is_ascii_alphanumeric() || "+-.".contains(c);
    if scheme.is_empty() || !scheme.chars().all(is_scheme) {
        return None;
    }
    let rest = rest.split(['?', '#', ';']).next()?;
    let (site, path) = rest.split_once('/').unwrap_or((rest, ""));
    let site = site.rsplit('@').next()?;
    let (host, port) = site.split_once(':').unwrap_or((site, ""));
    let host = host.strip_prefix("www.").unwrap_or(host);
    // (Else it is no site: a password whose "@" was cut off, or comes after a "/".)
    let is_port = port.chars().all(|c| c.is_ascii_digit());
    if host.is_empty() || host.len() > 253 || !is_port {
        return None;
    }
    let may_be_key = |part: &str| {
        part.split(['-', '_', '.', '~', '%']).any(|word| {
            word.chars().count() >= 20
                && word.contains(|c: char| c.is_numeric())
                && word.contains(char::is_alphabetic)
        })
    };
    let mut said = host.to_owned();
    for part in path.split('/').filter(|part| !part.is_empty()) {
        said.push('/');
        // Another address in it, or a query in disguise ("%3F").
        let is_odd = part.contains([':', '%']) || part.rfind('@').is_some_and(|at| at > 0);
        if is_odd || may_be_key(part) {
            said.push('…');
            break;
        }
        said.push_str(part);
    }
    Some(one_line(&said, 100))
}

/// `text` with each address as [`page`] says it.
fn without_addresses(text: &str) -> String {
    if !text.contains("://") {
        return text.to_owned();
    }
    let ends = |c: char| c.is_whitespace() || "\"<>“”".contains(c);
    let is_scheme = |c: char| c.is_ascii_alphanumeric() || "+-.".contains(c);
    let mut said = String::new();
    for part in text.split_inclusive(ends) {
        let word = part.trim_end_matches(ends);
        let Some(at) = word.find("://") else {
            said.push_str(part);
            continue;
        };
        let start = word[..at].trim_end_matches(is_scheme).len();
        // What ends the sentence around it, not the address.
        let end = word.trim_end_matches(|c| ",.;:!)]}'‘’`".contains(c)).len();
        let end = end.max(at);
        said.push_str(&word[..start]);
        said.push_str(&page(&word[start..end]).unwrap_or_else(|| "a page".to_owned()));
        said.push_str(&part[end..]);
    }
    said
}

/// Several of a kind at once: "Searching the web for 4 things".
pub(crate) fn several(group: Group, n: usize) -> Words {
    match group {
        Group::Web => say("Searching", format!("{n} things"), group).link("the web for"),
        Group::Page => say("Reading", format!("{n} web pages"), group),
        Group::Read => say("Reading", format!("{n} files"), group),
        Group::Change => say("Changing", format!("{n} files"), group),
        Group::Command => say("Running", format!("{n} commands"), group),
        Group::Script => say("Running", format!("{n} scripts"), group),
        Group::Search => say("Searching", format!("{n} things"), group).link("for"),
        Group::Helper => say("", format!("{n} helpers at work"), group),
        Group::Tool => say("Using", format!("{n} tools"), group),
    }
}
