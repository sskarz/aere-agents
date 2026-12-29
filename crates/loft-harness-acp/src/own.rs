// Changed for Aere Agents: new here.
//! The MCP servers in the person's own settings for OpenCode and Antigravity.
//! Both keep them in files the person may write in themselves, so one entry
//! is put in or taken out, and all else in the file stays as it is, their
//! comments too. (OpenCode has no command that takes one out, and each one's
//! command would want a key among its arguments.) Checked with OpenCode
//! 1.19.6 and 2.7.0.

use anyhow::{Context as _, Result, anyhow, bail, ensure};
use jsonc_parser::ParseOptions;
use jsonc_parser::cst::{CstInputValue, CstObject, CstRootNode};
use loft_harness::own::{MOST_SERVERS, OwnServer, Words, settings_file};
use loft_protocol::HarnessId;
use serde_json::{Map, Value};
use std::collections::HashMap;
use std::path::{Path, PathBuf};

const OPENCODE: Words = Words {
    agent: "OpenCode",
    url: "url",
    environment: "environment",
    headers: "headers",
    program: Some("local"),
    web: Some("remote"),
    is_one_list: true,
};
const ANTIGRAVITY: Words = Words {
    agent: "Antigravity",
    url: "serverUrl",
    environment: "env",
    headers: "headers",
    program: None,
    web: None,
    is_one_list: false,
};

const DAMAGED: &str = "its settings are damaged";
const CHANGED: &str = "Its settings changed just now. Try again.";

/// Where an agent keeps them.
pub struct Own {
    words: Words,
    /// What it reads, the one that counts most last.
    files: Vec<PathBuf>,
    /// The one of them that is made when there is none.
    makes: usize,
}

impl Own {
    pub fn of(agent: &str, env: &HashMap<String, String>) -> Option<Self> {
        let set = |name: &str| env.get(name).filter(|value| !value.is_empty());
        let home = || set("HOME").or_else(|| set("USERPROFILE")).map(Path::new);
        match agent {
            HarnessId::OPENCODE => {
                let config = set("XDG_CONFIG_HOME").map(PathBuf::from);
                let folder = config
                    .or_else(|| Some(home()?.join(".config")))?
                    .join("opencode");
                let files = ["config.json", "opencode.json", "opencode.jsonc"];
                let mut files: Vec<_> = files.map(|name| folder.join(name)).into();
                files.extend(set("OPENCODE_CONFIG").map(PathBuf::from));
                if let Some(other) = set("OPENCODE_CONFIG_DIR").map(Path::new) {
                    let of_it = ["opencode.json", "opencode.jsonc"];
                    files.extend(of_it.map(|name| other.join(name)));
                }
                let mut seen = std::collections::HashSet::new();
                files.retain(|file| seen.insert(file.clone()));
                Some(Self {
                    words: OPENCODE,
                    files,
                    makes: 1,
                })
            }
            HarnessId::ANTIGRAVITY => Some(Self {
                words: ANTIGRAVITY,
                files: vec![home()?.join(".gemini/config/mcp_config.json")],
                makes: 0,
            }),
            _ => None,
        }
    }

    pub fn servers(&self) -> Result<Vec<OwnServer>> {
        let mut all: Vec<OwnServer> = Vec::new();
        let mut rules = Vec::new();
        for file in &self.files {
            let Some(text) = settings_file(file)? else {
                continue;
            };
            let (_, settings) = parsed(&text)?;
            named_in(&settings, &mut rules);
            let entries = self.entries(&settings);
            ensure!(
                entries.len() <= MOST_SERVERS,
                "its settings have too many servers"
            );
            for (path, entry) in entries {
                let server = self.words.read(&path[path.len() - 1], entry);
                match all.iter_mut().find(|one| one.name == server.name) {
                    None => all.push(server),
                    // It puts what they say together.
                    Some(before) => {
                        *before = OwnServer {
                            obstacle: Some(format!(
                                "It is in more than one of {}’s settings files.",
                                self.words.agent
                            )),
                            ..server
                        }
                    }
                }
            }
        }
        // Its tools are called otherwise in a project, and a rule about them
        // would count for nothing.
        for server in all.iter_mut().filter(|one| one.obstacle.is_none()) {
            let is_plain = |c: char| c.is_ascii_alphanumeric() || c == '-' || c == '_';
            let name = server.name.replace(|c| !is_plain(c), "_") + "_";
            if self.words.agent == OPENCODE.agent && rules.iter().any(|one| is_about(one, &name)) {
                server.obstacle = Some("A rule in OpenCode’s settings is about it.".into());
            }
        }
        all.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(all)
    }

    /// Each server's place in a file's settings, and what is there.
    fn entries<'a>(&self, settings: &'a Value) -> Vec<(Vec<String>, &'a Map<String, Value>)> {
        let within = |at: &[&str], entries: &'a Value| {
            let at: Vec<String> = at.iter().map(|part| (*part).to_owned()).collect();
            let entries = entries.as_object().into_iter().flatten();
            entries
                .filter_map(|(name, entry)| {
                    let path = [at.clone(), vec![name.clone()]].concat();
                    Some((path, entry.as_object()?))
                })
                .collect::<Vec<_>>()
        };
        if self.words.agent == ANTIGRAVITY.agent {
            return within(&["mcpServers"], &settings["mcpServers"]);
        }
        // `mcp.<name>`, and `mcp.servers.<name>` since OpenCode 2.
        let mcp = &settings["mcp"];
        let mut all = within(&["mcp"], mcp);
        all.retain(|(_, entry)| is_server(entry));
        if has_new_form(mcp) {
            all.extend(within(&["mcp", "servers"], &mcp["servers"]));
        }
        all
    }

    /// Into the last file that has a place for servers (the one it was taken
    /// out of kept its own), else the last there is.
    pub fn add(&self, server: &OwnServer) -> Result<()> {
        let mut into: Option<(&PathBuf, Option<String>, Value, bool)> = None;
        for file in &self.files {
            let Some(text) = settings_file(file)? else {
                continue;
            };
            let (_, settings) = parsed(&text)?;
            let has_place = settings.get("mcp").or(settings.get("mcpServers")).is_some();
            if has_place || !matches!(into, Some((.., true))) {
                into = Some((file, Some(text), settings, has_place));
            }
        }
        let none = || (&self.files[self.makes], None, Value::Null, false);
        let (file, text, settings, _) = into.unwrap_or_else(none);
        let mut path = match self.words.agent == ANTIGRAVITY.agent {
            true => vec!["mcpServers".to_owned()],
            false if has_new_form(&settings["mcp"]) => vec!["mcp".into(), "servers".into()],
            false => vec!["mcp".into()],
        };
        path.push(server.name.clone());
        let entry = self.words.entry(server);
        let edited = edited(text.as_deref().unwrap_or("{}\n"), &path, Some(entry))?;
        replace(file, text.as_deref(), &edited)
    }

    /// That very one: not another that has its name by now.
    pub fn remove(&self, server: &OwnServer) -> Result<()> {
        let name = &server.name;
        let mut places = Vec::new();
        for file in &self.files {
            let Some(text) = settings_file(file)? else {
                continue;
            };
            let (_, settings) = parsed(&text)?;
            let mut entries = self.entries(&settings).into_iter();
            let it = entries.find(|(path, _)| path.last() == Some(name));
            let it = it.map(|(path, entry)| (path, self.words.read(name, entry)));
            places.extend(it.map(|(path, now)| (file, text, path, now)));
        }
        let [(file, text, path, now)] = places.as_slice() else {
            bail!("{}’s settings don’t have it once.", self.words.agent);
        };
        ensure!(now.runs_the_same(server), CHANGED);
        replace(file, Some(text), &edited(text, path, None)?)
    }
}

/// An entry of the older form that says what it runs or where it is.
fn is_server(entry: &Map<String, Value>) -> bool {
    let mut says = ["type", "command", "url"].iter();
    says.any(|key| entry.contains_key(*key))
}

/// Every name of a tool outside `mcp`: `github_*` in the permissions, or in
/// an agent's tools.
fn named_in(settings: &Value, rules: &mut Vec<String>) {
    match settings {
        Value::Object(object) => {
            for (key, value) in object.iter().filter(|(key, _)| *key != "mcp") {
                rules.push(key.clone());
                named_in(value, rules);
            }
        }
        Value::Array(list) => list.iter().for_each(|one| named_in(one, rules)),
        Value::String(text) => rules.push(text.clone()),
        _ => {}
    }
}

/// Whether a rule is about tools whose names begin with `name`: `github_*`,
/// `github_read`, `git*`. (`*` is about all, also in a project.)
fn is_about(rule: &str, name: &str) -> bool {
    let plain = rule.split(['*', '?']).next().unwrap_or_default();
    let is_pattern = plain.len() < rule.len();
    plain.starts_with(name) || (is_pattern && !plain.is_empty() && name.starts_with(plain))
}

pub fn has_new_form(mcp: &Value) -> bool {
    mcp["servers"].as_object().is_some_and(|it| !is_server(it))
}

/// A file's settings, with comments and commas as OpenCode takes them. An
/// error never has any of the text.
fn parsed(text: &str) -> Result<(CstRootNode, Value)> {
    let text = text.trim_start_matches('\u{feff}');
    let options = ParseOptions {
        allow_comments: true,
        allow_loose_object_property_names: false,
        allow_trailing_commas: true,
        allow_missing_commas: false,
        allow_single_quoted_strings: false,
        allow_hexadecimal_numbers: false,
        allow_unary_plus_numbers: false,
        ..ParseOptions::default()
    };
    let text = if text.trim().is_empty() { "{}" } else { text };
    let root = CstRootNode::parse(text, &options).map_err(|_| anyhow!(DAMAGED))?;
    let value = root.to_serde_value().filter(Value::is_object);
    Ok((root, value.context(DAMAGED)?))
}

/// `text` with `entry` at `path`, where there is none, or without the one
/// that is there. Nothing else in it changes.
fn edited(text: &str, path: &[String], entry: Option<Value>) -> Result<String> {
    let (root, mut wanted) = parsed(text)?;
    let (name, places) = path.split_last().context("no name")?;
    let is_added = entry.is_some();
    // What it has to say afterwards, or nothing was done.
    let mut place = &mut wanted;
    for key in places {
        let object = place.as_object_mut().context(DAMAGED)?;
        if is_added {
            place = object
                .entry(key)
                .or_insert_with(|| Value::Object(Map::new()));
        } else {
            place = object.get_mut(key).context(CHANGED)?;
        }
    }
    let place = place.as_object_mut().context(DAMAGED)?;
    let before = match &entry {
        Some(entry) => place.insert(name.clone(), entry.clone()),
        None => place.remove(name),
    };
    ensure!(before.is_none() == is_added, CHANGED);

    let mut object: CstObject = root.object_value().context(DAMAGED)?;
    for key in places {
        object = object.object_value_or_set(key);
    }
    match entry {
        Some(entry) => {
            object.append(name, input(&entry));
        }
        None => object.get(name).context(CHANGED)?.remove(),
    }
    let mut edited = root.to_string();
    if text.starts_with('\u{feff}') {
        edited.insert(0, '\u{feff}');
    }
    ensure!(
        parsed(&edited)?.1 == wanted,
        "It can’t be put in its settings."
    );
    Ok(edited)
}

fn input(value: &Value) -> CstInputValue {
    match value {
        Value::Null => CstInputValue::Null,
        Value::Bool(is) => CstInputValue::Bool(*is),
        Value::Number(number) => CstInputValue::Number(number.to_string()),
        Value::String(text) => CstInputValue::String(text.clone()),
        Value::Array(list) => CstInputValue::Array(list.iter().map(input).collect()),
        Value::Object(object) => {
            let object = object.iter();
            CstInputValue::Object(
                object
                    .map(|(key, value)| (key.clone(), input(value)))
                    .collect(),
            )
        }
    }
}

/// Writes it whole or not at all, if it still says `was`. One that is a link
/// stays one.
fn replace(file: &Path, was: Option<&str>, text: &str) -> Result<()> {
    let file = &loft_config::canonicalize(file).unwrap_or_else(|_| file.to_owned());
    if let Some(folder) = file.parent() {
        std::fs::create_dir_all(folder)?;
    }
    let is_as_it_was = || Ok::<_, anyhow::Error>(settings_file(file)?.as_deref() == was);
    ensure!(is_as_it_was()?, CHANGED);
    loft_config::replace_keeping_mode(file, text.as_bytes())?;
    // (What moves back is about to go where it was.)
    loft_config::settle(file);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn of(agent: &str, home: &Path) -> Own {
        let home = home.to_string_lossy().into_owned();
        let env = HashMap::from([("HOME".to_owned(), home)]);
        Own::of(agent, &env).unwrap()
    }

    fn opencode(home: &Path, files: &[(&str, &str)]) -> Own {
        let folder = home.join(".config/opencode");
        std::fs::create_dir_all(&folder).unwrap();
        for (name, text) in files {
            std::fs::write(folder.join(name), text).unwrap();
        }
        of(HarnessId::OPENCODE, home)
    }

    fn says(home: &Path, name: &str) -> String {
        std::fs::read_to_string(home.join(".config/opencode").join(name)).unwrap()
    }

    const MINE: &str = r#"{
  // Mine, don't touch.
  "$schema": "https://opencode.ai/config.json",
  "mcp": {
    /* the first */
    "one": { "type": "local", "command": ["npx", "x"], "environment": { "A": "sk-1" } }, // it
    "two": {
      "type": "remote",
      "url": "https://a.example"
    },
  },
  "theme": "ink" // the last
}
"#;

    #[test]
    fn one_goes_and_comes_back_and_the_rest_stays() {
        let home = tempfile::tempdir().unwrap();
        let own = opencode(home.path(), &[("opencode.jsonc", MINE)]);
        let all = own.servers().unwrap();
        let names: Vec<_> = all.iter().map(|one| &*one.name).collect();
        assert_eq!(names, ["one", "two"]);
        assert!(all.iter().all(|one| one.obstacle.is_none()));

        own.remove(&all[1]).unwrap();
        let without = says(home.path(), "opencode.jsonc");
        for kept in [
            "// Mine, don't touch.",
            "/* the first */",
            "// the last",
            "sk-1",
        ] {
            assert!(without.contains(kept), "{without}");
        }
        assert!(!without.contains("a.example"));
        assert_eq!(own.servers().unwrap(), all[..1]);
        assert!(own.remove(&all[1]).is_err(), "it isn't there");
        let another = OwnServer {
            keys: Default::default(),
            ..all[0].clone()
        };
        assert!(own.remove(&another).is_err(), "not the one that was meant");

        own.add(&all[1]).unwrap();
        assert_eq!(own.servers().unwrap(), all);
        assert!(own.add(&all[1]).is_err(), "never over one that is there");
        own.remove(&all[0]).unwrap();
        own.remove(&all[1]).unwrap();
        assert!(own.servers().unwrap().is_empty());
        let left = says(home.path(), "opencode.jsonc");
        assert!(left.contains("\"theme\": \"ink\" // the last"), "{left}");
    }

    #[test]
    fn both_forms_are_read_and_written_as_they_stand() {
        let home = tempfile::tempdir().unwrap();
        let new =
            r#"{"mcp": {"timeout": {}, "servers": {"one": {"type": "local", "command": ["a"]}}}}"#;
        let own = opencode(home.path(), &[("opencode.json", new)]);
        let one = own.servers().unwrap().remove(0);
        own.remove(&one).unwrap();
        own.add(&one).unwrap();
        assert_eq!(
            parsed(&says(home.path(), "opencode.json")).unwrap().1,
            parsed(new).unwrap().1
        );
        // One that is called so isn't the newer form.
        let odd = r#"{"mcp": {"servers": {"type": "local", "command": ["a"]}}}"#;
        let own = opencode(home.path(), &[("opencode.json", odd)]);
        let servers = own.servers().unwrap();
        assert_eq!(servers[0].name, "servers");
        own.remove(&servers[0]).unwrap();
        assert!(own.servers().unwrap().is_empty());
    }

    #[test]
    fn a_file_is_made_when_there_is_none() {
        let home = tempfile::tempdir().unwrap();
        for agent in [HarnessId::OPENCODE, HarnessId::ANTIGRAVITY] {
            let own = of(agent, home.path());
            assert!(own.servers().unwrap().is_empty());
            let entry = json!({"command": ["npx"], "env": {"A": "k"}, "environment": {"A": "k"}});
            let mut one = own.words.read("one", entry.as_object().unwrap());
            one.obstacle = None;
            own.add(&one).unwrap();
            assert_eq!(own.servers().unwrap(), [one]);
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt as _;
                let made = std::fs::metadata(&own.files[own.makes]).unwrap();
                assert_eq!(made.permissions().mode() & 0o777, 0o600);
            }
        }
        assert!(home.path().join(".gemini/config/mcp_config.json").exists());
        assert!(home.path().join(".config/opencode/opencode.json").exists());
    }

    #[test]
    fn one_in_two_files_stays_where_it_is() {
        let home = tempfile::tempdir().unwrap();
        let files = [("opencode.json", MINE), ("opencode.jsonc", MINE)];
        let own = opencode(home.path(), &files);
        let all = own.servers().unwrap();
        assert_eq!(all.len(), 2);
        assert!(all[0].obstacle.as_ref().unwrap().contains("more than one"));
        assert!(own.remove(&all[0]).is_err());
        assert_eq!(says(home.path(), "opencode.jsonc"), MINE);
    }

    #[test]
    fn it_goes_back_to_the_file_it_came_from() {
        let home = tempfile::tempdir().unwrap();
        let files = [("opencode.json", MINE), ("opencode.jsonc", "{}")];
        let own = opencode(home.path(), &files);
        for one in own.servers().unwrap() {
            own.remove(&one).unwrap();
            own.add(&one).unwrap();
        }
        assert_eq!(own.servers().unwrap().len(), 2);
        assert_eq!(says(home.path(), "opencode.jsonc"), "{}");
    }

    #[test]
    fn the_files_the_person_names_count_too() {
        let home = tempfile::tempdir().unwrap();
        let at = |name: &str| home.path().join(name).to_string_lossy().into_owned();
        std::fs::create_dir(at("dir")).unwrap();
        let one = |name: &str| json!({"mcp": {name: {"type": "local", "command": ["x"]}}});
        std::fs::write(at("own.json"), one("a").to_string()).unwrap();
        std::fs::write(at("dir/opencode.json"), one("b").to_string()).unwrap();
        let env = [
            ("HOME", at("")),
            ("OPENCODE_CONFIG", at("own.json")),
            ("OPENCODE_CONFIG_DIR", at("dir")),
        ];
        let env = env.map(|(name, value)| (name.to_owned(), value)).into();
        let own = Own::of(HarnessId::OPENCODE, &env).unwrap();
        let names: Vec<_> = own
            .servers()
            .unwrap()
            .into_iter()
            .map(|one| one.name)
            .collect();
        assert_eq!(names, ["a", "b"]);
    }

    #[test]
    fn one_that_a_rule_is_about_stays_where_it_is() {
        let home = tempfile::tempdir().unwrap();
        let one = json!({"type": "local", "command": ["x"]});
        let settings = json!({"mcp": {"git": one, "github": one, "my.notes": one, "sentry_io": one,
            "web": one}, "permission": {"*": "ask", "github_*": "ask", "sentry_io*": "deny"}, "agent": {"a": {"tools": {"my_notes_add": false}}},
            "instructions": ["web.md"]});
        let own = opencode(home.path(), &[("opencode.json", &settings.to_string())]);
        let all = own.servers().unwrap().into_iter();
        let stay: Vec<_> = all.filter(|one| one.obstacle.is_some()).collect();
        let names: Vec<_> = stay.iter().map(|one| &*one.name).collect();
        assert_eq!(names, ["github", "my.notes", "sentry_io"]);
    }

    #[test]
    fn what_cant_be_read_is_an_error_without_its_text() {
        let home = tempfile::tempdir().unwrap();
        let entry = json!({"command": ["x"]});
        let one = |name: &str| OPENCODE.read(name, entry.as_object().unwrap());
        for text in [
            "{\"a\": \"sk-1",
            "[]",
            "{\"mcp\": sk-1}",
            &"[".repeat(200_000),
        ] {
            let own = opencode(home.path(), &[("opencode.json", text)]);
            let why = format!("{:?}", own.servers().unwrap_err());
            assert!(!why.contains("sk-1"), "{why}");
            assert!(own.remove(&one("one")).is_err());
            assert_eq!(says(home.path(), "opencode.json"), text);
        }
        // A name that is there twice: which one counts isn't ours to say.
        let twice = r#"{"mcp": {"a": {"command": ["x"]}, "a": {"command": ["y"]}}}"#;
        let own = opencode(home.path(), &[("opencode.json", twice)]);
        assert!(own.remove(&one("a")).is_err());
        assert_eq!(says(home.path(), "opencode.json"), twice);
    }

    #[cfg(unix)]
    #[test]
    fn a_file_that_is_a_link_stays_one_and_keeps_its_mode() {
        use std::os::unix::fs::PermissionsExt as _;
        let home = tempfile::tempdir().unwrap();
        let own = opencode(home.path(), &[]);
        let (real, link) = (home.path().join("dotfiles.json"), &own.files[1]);
        std::fs::write(&real, MINE).unwrap();
        std::fs::set_permissions(&real, std::fs::Permissions::from_mode(0o644)).unwrap();
        std::os::unix::fs::symlink(&real, link).unwrap();
        own.remove(&own.servers().unwrap()[0]).unwrap();
        assert!(std::fs::symlink_metadata(link).unwrap().is_symlink());
        let about = std::fs::metadata(&real).unwrap();
        assert_eq!(about.permissions().mode() & 0o777, 0o644);
        assert!(!std::fs::read_to_string(&real).unwrap().contains("sk-1"));
        assert_eq!(
            std::fs::read_dir(link.parent().unwrap()).unwrap().count(),
            1
        );
    }
}
