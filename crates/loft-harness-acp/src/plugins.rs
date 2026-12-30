// Changed for Aere Agents: new here.
//! What Antigravity and OpenCode have for all of their chats.
//!
//! OpenCode has no word for a plugin that is off in every chat (its `-name`
//! wants an ID that only the running plugin knows). One that is off is taken
//! out of its settings, and what stood there is kept in a file of ours.
//! Checked with Antigravity 1.6.2, OpenCode 1.19.6 and 2.7.0.

use crate::own::{Own, has_new_form};
use anyhow::{Context as _, Result, anyhow, bail, ensure};
use loft_harness::jsonc::{DAMAGED, Settings};
use loft_harness::plugins::{
    self, FETCHES, Pick, Places, Plugins, Program, Setup, SkillAt, Thing, WAIT, checked, is_older,
    name_of,
};
use loft_protocol::{AgentPlugin, HarnessId};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::Arc;

pub fn of(
    agent: &str,
    binary: PathBuf,
    env: &Arc<HashMap<String, String>>,
    private: &Path,
) -> Option<Box<dyn Plugins>> {
    let set = |name: &str| env.get(name).filter(|value| !value.is_empty());
    let home = PathBuf::from(set("HOME").or_else(|| set("USERPROFILE"))?);
    let own = Own::of(agent, env)?;
    let program = |agent| Program {
        agent,
        binary,
        env: env.clone(),
        without: &[],
    };
    match agent {
        HarnessId::ANTIGRAVITY => Some(Box::new(Antigravity {
            program: program("Antigravity"),
            own,
            home,
        })),
        HarnessId::OPENCODE => Some(Box::new(OpenCode {
            program: program("OpenCode"),
            own,
            kept: private.join("opencode-off.json"),
            home,
        })),
        _ => None,
    }
}

/// The names of the ones that are off in its settings.
fn servers_off(own: &Own) -> Result<BTreeSet<String>> {
    let servers = own.servers().map_err(|why| {
        let file = own
            .files()
            .iter()
            .find(|file| Settings::read(file).is_err());
        unread(file.map_or(own.made(), |file| file), &why)
    });
    let off = servers?.into_iter().filter(|one| !one.is_on);
    Ok(off.map(|one| one.name).collect())
}

struct Antigravity {
    program: Program,
    own: Own,
    home: PathBuf,
}

impl Antigravity {
    fn list(&self) -> Result<Vec<AgentPlugin>> {
        let list = ["plugin", "list", "--json"];
        let said = self.program.says(&list, "list its plugins", WAIT)?;
        if said.contains("No plugins installed") {
            return Ok(Vec::new());
        }
        let list = plugins::list_in(&said);
        let list = list.context("Aere can’t read Antigravity’s list of plugins.")?;
        let read = |one: &Value| {
            let is_on = one["enabled"].as_bool().unwrap_or(true);
            let plugin = plugins::plugin(one["name"].as_str()?, one["version"].as_str(), is_on);
            Some(AgentPlugin {
                folder: one["path"].as_str().map(str::to_owned),
                ..plugin
            })
        };
        Ok(list.iter().filter_map(read).collect())
    }

    fn does(&self, args: &[&str], what: &str) -> Result<()> {
        self.program.says(args, what, FETCHES).map(|_| ())
    }
}

impl Plugins for Antigravity {
    fn places(&self) -> Places {
        let its = self.home.join(".gemini");
        Places {
            skills: vec![
                its.join("skills"),
                its.join("config/skills"),
                self.home.join(".agents/skills"),
                its.join("antigravity-cli/skills"),
            ],
            commands: Vec::new(),
            helpers: vec![(its.join("config/agents"), Some("agent.md"))],
            instructions: its.join("GEMINI.md"),
            own_plugins: None,
        }
    }

    fn setup(&self, _: &[SkillAt]) -> Result<Setup> {
        Ok(Setup {
            plugins: self.list()?,
            servers_off: servers_off(&self.own)?,
            ..Setup::default()
        })
    }

    fn can_switch_skills(&self) -> bool {
        false
    }

    fn turn(&self, thing: Thing, is_on: bool) -> Result<()> {
        let word = if is_on { "enable" } else { "disable" };
        let what = thing.turned(is_on);
        match thing {
            Thing::Plugin(plugin) => self.does(&["plugin", word, checked(&plugin.id)?], &what),
            Thing::Server(name) => self.does(&["mcp", word, checked(name)?], &what),
            _ => bail!("Antigravity can’t turn that off."),
        }
    }

    /// (Its program knows its marketplace's names only inside a chat, so it
    /// is given the files the person was shown.)
    fn install(&self, pick: &Pick) -> Result<()> {
        let folder = pick.folder.as_deref();
        let folder = folder.context("Aere has no files to give Antigravity.")?;
        let what = format!("add {}", name_of(&plugins::plugin(&pick.id, None, true)));
        self.does(&["plugin", "install", &plugins::text_of(folder)], &what)
    }

    fn update(&self, plugin: &AgentPlugin, to: &Pick) -> Result<()> {
        let done = self.install(to);
        // (Installing turns it on, also when it says that it failed.)
        match plugin.is_on {
            true => done,
            false => done.and(self.turn(Thing::Plugin(plugin), false)),
        }
    }

    fn remove(&self, plugin: &AgentPlugin) -> Result<()> {
        let what = format!("remove {}", name_of(plugin));
        self.does(&["plugin", "uninstall", checked(&plugin.id)?], &what)
    }

    fn bring_over(&self) -> Result<(Vec<AgentPlugin>, Result<()>)> {
        let before = self.list()?;
        let ended = self.does(&["plugin", "import", "claude"], "bring them over");
        let after = self.list().map_err(|err| {
            anyhow!("Some may be in Antigravity by now, and on. Aere couldn’t look: {err}")
        });
        let after = after?.into_iter();
        let is_new = |one: &AgentPlugin| before.iter().all(|had| had.id != one.id);
        Ok((after.filter(is_new).collect(), ended))
    }

    fn sign_in(&self, _: &str, _: &dyn Fn() -> bool) -> Result<()> {
        bail!(
            "Antigravity has no command to sign in to a server. Add the server again with its \
             key as a header, or sign in from the Antigravity app."
        )
    }
}

/// An entry that was taken out of a list in OpenCode's settings.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct Off {
    file: PathBuf,
    list: String,
    entry: Value,
}

struct OpenCode {
    program: Program,
    own: Own,
    home: PathBuf,
    /// The entries that are off: for the person alone, as one may have a key
    /// in it.
    kept: PathBuf,
}

/// `file` can't be read, in a sentence.
fn unread(file: &Path, why: &anyhow::Error) -> anyhow::Error {
    let name = file.file_name().unwrap_or_default().to_string_lossy();
    match why.to_string() == DAMAGED {
        true => anyhow!("Aere can’t read {name}: it isn’t valid JSON."),
        false => anyhow!("Aere can’t read {name}."),
    }
}

/// OpenCode 2's name for the list, and 1's.
const LISTS: [&str; 2] = ["plugins", "plugin"];

/// `"name@version"`, `{"package": …}` or, in OpenCode 1, `["name", {…}]`.
fn module(entry: &Value) -> Option<&str> {
    let text = entry.as_str().or_else(|| entry["package"].as_str());
    text.or_else(|| entry[0].as_str())
}

/// `entry` with another version, and whatever else is in it.
fn renamed(mut entry: Value, to: &str) -> Value {
    match &mut entry {
        Value::Object(object) => drop(object.insert("package".into(), to.into())),
        Value::Array(list) if !list.is_empty() => list[0] = to.into(),
        _ => entry = to.into(),
    }
    entry
}

/// The name npm has it under, without the version it is pinned to.
pub fn npm_name(module: &str) -> &str {
    let at = module.char_indices().skip(1).find(|(_, c)| *c == '@');
    at.map_or(module, |(at, _)| &module[..at])
}

/// An address without what may be a key in it: what is before the `@`, and what follows a `?` or `#`.
fn bare(address: &str) -> String {
    let Some((scheme, rest)) = address.split_once("://") else {
        return address.to_owned();
    };
    let rest = rest.split(['?', '#']).next().unwrap_or_default();
    let (host, path) = match rest.split_once('/') {
        Some((host, path)) => (host, format!("/{path}")),
        None => (rest, String::new()),
    };
    let host = host.rsplit('@').next().unwrap_or(host);
    format!("{scheme}://{host}{path}")
}

/// What a module goes by here: as it is written, or without a key that is in its address. Two that differ only in that are told apart.
fn id_of(module: &str) -> String {
    use std::hash::{DefaultHasher, Hash as _, Hasher as _};
    let (name, address) = parts_of(module);
    let shown = format!("{name}{}", bare(address));
    if shown == module {
        return shown;
    }
    let mut print = DefaultHasher::new();
    module.hash(&mut print);
    format!("{shown}#{:08x}", print.finish() as u32)
}

/// "name@" and the address it has it from; "" and the module where that is all of it.
fn parts_of(module: &str) -> (&str, &str) {
    let Some(scheme) = module.find("://") else {
        return (module, "");
    };
    let at = module[..scheme].rfind('@').map_or(0, |at| at + 1);
    module.split_at(at)
}

fn read(module: &str, is_on: bool) -> AgentPlugin {
    let (name, address) = parts_of(module);
    let is_address = name.is_empty();
    let is_file = module.starts_with(['.', '/', '\\', '~'])
        || module.starts_with("file:")
        || Path::new(module).is_absolute();
    let shown = format!("{name}{}", bare(address));
    let name = if is_file || is_address {
        &shown
    } else {
        npm_name(&shown)
    };
    let version = shown.get(name.len() + 1..);
    let last = shown.rsplit(['/', '\\']).find(|part| !part.is_empty());
    AgentPlugin {
        id: id_of(module),
        slug: name.to_owned(),
        marketplace: (!is_file && !is_address).then(|| "npm".to_owned()),
        version: version.filter(|text| !text.is_empty()).map(str::to_owned),
        is_on,
        title: if is_file {
            last.unwrap_or(&shown)
        } else {
            name
        }
        .to_owned(),
        ..AgentPlugin::default()
    }
}

/// The rules about one skill, by its name: whether the answer is no.
/// OpenCode 2's (the last that names it counts), and 1's.
fn denied(settings: &Value, into: &mut HashMap<String, bool>) {
    let older = settings["permission"]["skill"].as_object();
    for (name, effect) in older.into_iter().flatten() {
        into.insert(name.clone(), effect == "deny");
    }
    let rules = settings["permissions"].as_array().into_iter().flatten();
    for rule in rules.filter(|rule| rule["action"] == "skill") {
        if let Some(name) = rule["resource"].as_str() {
            into.insert(name.to_owned(), rule["effect"] == "deny");
        }
    }
}

/// Takes out what says no to exactly this skill.
fn allow(settings: &mut Settings, name: &str) -> Result<()> {
    settings.take(&["permissions"], |rule| {
        rule["action"] == "skill" && rule["resource"] == name && rule["effect"] == "deny"
    })?;
    if settings.value()["permission"]["skill"][name] == "deny" {
        settings.remove(&["permission", "skill", name])?;
    }
    Ok(())
}

impl OpenCode {
    fn kept(&self) -> Result<Vec<Off>> {
        let text = match std::fs::read(&self.kept) {
            Ok(text) => text,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(_) => bail!("Aere can’t read which of OpenCode’s plugins are off."),
        };
        // (Never written over when it can't be read: an entry may be there
        // and nowhere else.)
        serde_json::from_slice(&text)
            .ok()
            .context("Aere can’t read which of OpenCode’s plugins are off.")
    }

    fn keep(&self, all: &[Off]) -> Result<()> {
        let done = match all.is_empty() {
            true => match std::fs::remove_file(&self.kept) {
                Err(err) if err.kind() != std::io::ErrorKind::NotFound => Err(err),
                _ => Ok(()),
            },
            false => {
                loft_config::replace_private(&self.kept, &serde_json::to_vec(all)?).map(|()| {
                    // (It is about to go from the settings: a power cut mustn't take it from both.)
                    loft_config::settle(&self.kept);
                })
            }
        };
        done.ok()
            .context("Aere couldn’t keep what is off, so it’s still on.")
    }

    fn settings(&self) -> impl Iterator<Item = Result<Settings>> {
        let files = self.own.files().iter();
        files.filter_map(|file| {
            Settings::read(file)
                .map_err(|why| unread(file, &why))
                .transpose()
        })
    }

    /// Whether it is OpenCode 2 or newer.
    fn is_new(&self) -> Result<bool> {
        let said = self.program.says(&["--version"], "say its version", WAIT)?;
        let last = said.trim().lines().last().unwrap_or_default();
        let version = last.trim_start_matches(|c: char| !c.is_ascii_digit());
        // (Older than one that every version is older than: it is one.)
        ensure!(
            is_older(version, "999999.0.0"),
            "Aere can’t tell which OpenCode this is."
        );
        Ok(!is_older(version, "2.0.0-0"))
    }

    fn does(&self, args: &[&str], what: &str) -> Result<()> {
        let args = [&["plugin"], args].concat();
        self.program.says(&args, what, FETCHES).map(|_| ())
    }

    fn take_out(&self, plugin: &AgentPlugin, keeps: bool) -> Result<()> {
        let is_it = |entry: &Value| module(entry).is_some_and(|it| id_of(it) == plugin.id);
        let before = self.kept()?;
        let mut kept = before.clone();
        // (While it goes on or off, one that was kept and isn't in the settings again stays kept: it may be there and nowhere else.)
        kept.retain(|off| keeps || !is_it(&off.entry));
        let mut all = Vec::new();
        for settings in self.settings() {
            let mut settings = settings?;
            let mut has_it = false;
            for list in LISTS {
                // (It may be there more than once, each time with other options.)
                let entries = settings.take(&[list], is_it)?;
                if entries.is_empty() {
                    continue;
                }
                has_it = true;
                if keeps {
                    let file = settings.file().to_owned();
                    kept.retain(|off| !is_it(&off.entry) || off.file != file || off.list != list);
                    kept.extend(entries.into_iter().map(|entry| Off {
                        file: file.clone(),
                        list: list.to_owned(),
                        entry,
                    }));
                }
            }
            if has_it {
                all.push(settings);
            }
        }
        if all.is_empty() && keeps {
            return Ok(());
        }
        // (Before its settings are written: it is never in neither place.)
        if kept != before && keeps {
            self.keep(&kept)?;
        }
        for settings in all {
            settings.save()?;
        }
        if !keeps {
            self.keep(&kept)?;
        }
        Ok(())
    }

    fn put_back(&self, plugin: &AgentPlugin) -> Result<()> {
        let is_it = |entry: &Value| module(entry).is_some_and(|it| id_of(it) == plugin.id);
        let (back, kept): (Vec<_>, Vec<_>) =
            self.kept()?.into_iter().partition(|off| is_it(&off.entry));
        let places: BTreeSet<_> = back.iter().map(|off| (&off.file, &off.list)).collect();
        for place @ (file, list) in places {
            let settings = Settings::read_or_new(file);
            let mut settings = settings.map_err(|why| unread(file, &why))?;
            let there = settings.value()[list].as_array();
            if there.into_iter().flatten().any(is_it) {
                continue;
            }
            for off in back.iter().filter(|off| (&off.file, &off.list) == place) {
                settings.push(&[list], off.entry.clone())?;
            }
            settings.save()?;
        }
        match back.is_empty() {
            true => Ok(()),
            false => self.keep(&kept),
        }
    }

    /// Its settings name the version: OpenCode fetches another one when they
    /// name that.
    fn rename(&self, from: &str, to: &str) -> Result<()> {
        let is_it = |entry: &Value| module(entry).is_some_and(|it| id_of(it) == from);
        let mut kept = self.kept()?;
        for off in kept.iter_mut().filter(|off| is_it(&off.entry)) {
            off.entry = renamed(off.entry.take(), to);
        }
        for settings in self.settings() {
            let mut settings = settings?;
            for list in LISTS {
                for entry in settings.take(&[list], is_it)? {
                    settings.push(&[list], renamed(entry, to))?;
                }
            }
            settings.save()?;
        }
        self.keep(&kept)
    }

    fn turn_server(&self, name: &str, is_on: bool) -> Result<()> {
        // (The last one that has it counts most.)
        let all = self.settings().collect::<Result<Vec<_>>>()?;
        for mut settings in all.into_iter().rev() {
            let mcp = &settings.value()["mcp"];
            // `mcp.servers.<name>`, OpenCode 2: `disabled`. `mcp.<name>`,
            // before it: `enabled`.
            if has_new_form(mcp) && mcp["servers"][name].is_object() {
                settings.set(&["mcp", "servers", name, "disabled"], json!(!is_on))?;
            } else if mcp[name].is_object() {
                settings.set(&["mcp", name, "enabled"], json!(is_on))?;
            } else {
                continue;
            }
            return settings.save().map(|_| ());
        }
        bail!("OpenCode’s settings don’t list {name} any more.")
    }

    fn turn_skill(&self, name: &str, is_on: bool) -> Result<()> {
        let mut all = self.settings().collect::<Result<Vec<_>>>()?;
        for settings in &mut all {
            allow(settings, name)?;
        }
        if !is_on {
            if all.is_empty() {
                let made = self.own.made();
                all.push(Settings::read_or_new(made).map_err(|why| unread(made, &why))?);
            }
            let last = all.last_mut().context("no settings")?;
            match self.is_new()? {
                true => {
                    let rule = json!({ "action": "skill", "resource": name, "effect": "deny" });
                    last.push(&["permissions"], rule)?;
                }
                false => last.set(&["permission", "skill", name], json!("deny"))?,
            }
        }
        for settings in all {
            settings.save()?;
        }
        Ok(())
    }
}

impl Plugins for OpenCode {
    fn places(&self) -> Places {
        let folder = self.own.files()[0].parent().unwrap_or(&self.home);
        // (The older name of each folder, too.)
        let both = |a: &str, b: &str| [folder.join(a), folder.join(b)];
        let mut skills = Vec::from(both("skills", "skill"));
        skills.push(self.home.join(".claude/skills"));
        skills.push(self.home.join(".agents/skills"));
        Places {
            skills,
            commands: both("commands", "command").into(),
            helpers: both("agents", "agent").map(|folder| (folder, None)).into(),
            instructions: folder.join("AGENTS.md"),
            own_plugins: Some(folder.join("plugins")),
        }
    }

    fn setup(&self, skills: &[SkillAt]) -> Result<Setup> {
        let mut plugins: Vec<AgentPlugin> = Vec::new();
        let mut add = |entry: &Value, is_on: bool| {
            let Some(module) = module(entry) else { return };
            // ("-name" leaves one of its own out, "*" stands for all.)
            let is_one = !module.is_empty() && !module.starts_with('-') && !module.contains('*');
            if is_one && plugins.iter().all(|one| one.id != id_of(module)) {
                plugins.push(read(module, is_on));
            }
        };
        let mut no = HashMap::new();
        for settings in self.settings() {
            let settings = settings?;
            let settings = settings.value();
            let entries = LISTS.iter().filter_map(|list| settings[*list].as_array());
            entries.flatten().for_each(|entry| add(entry, true));
            denied(settings, &mut no);
        }
        // (Those that are off are missed when that can't be read; whatever would change them says why.)
        let kept = self.kept().unwrap_or_default();
        kept.iter().for_each(|off| add(&off.entry, false));
        plugins.sort_by_key(|one| one.title.to_lowercase());
        let off = skills
            .iter()
            .filter(|skill| no.get(&skill.name) == Some(&true));
        Ok(Setup {
            servers_off: servers_off(&self.own)?,
            skills_off: off.map(|skill| skill.folder.clone()).collect(),
            apps: Vec::new(),
            plugins,
        })
    }

    fn turn(&self, thing: Thing, is_on: bool) -> Result<()> {
        match thing {
            Thing::Plugin(plugin) if is_on => self.put_back(plugin),
            Thing::Plugin(plugin) => self.take_out(plugin, true),
            Thing::Server(name) => self.turn_server(name, is_on),
            Thing::Skill(skill) => self.turn_skill(&skill.name, is_on),
            Thing::App(..) => bail!("OpenCode can’t turn that off."),
        }
    }

    fn install(&self, pick: &Pick) -> Result<()> {
        let id = checked(&pick.id)?;
        let what = format!("add {id}");
        match self.is_new()? {
            true => self.does(&["add", id], &what),
            false => self.does(&[id, "--global"], &what),
        }
    }

    fn update(&self, plugin: &AgentPlugin, to: &Pick) -> Result<()> {
        if to.id != plugin.id {
            return self.rename(&plugin.id, checked(&to.id)?);
        }
        let id = checked(&plugin.id)?;
        let what = format!("update {}", name_of(plugin));
        match self.is_new()? {
            true => self.does(&["update", id], &what),
            false => self.does(&[id, "--global", "--force"], &what),
        }
    }

    fn remove(&self, plugin: &AgentPlugin) -> Result<()> {
        self.take_out(plugin, false)
    }

    fn sign_in(&self, server: &str, _: &dyn Fn() -> bool) -> Result<()> {
        bail!("OpenCode signs in to a server in a terminal: opencode mcp auth {server}")
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    /// A stand-in: it says `version`, keeps what it is told in `told`, and
    /// answers a plugin list with `list`.
    fn agent(id: &str, home: &Path, version: &str) -> Box<dyn Plugins> {
        let dir = home.display();
        let script = format!(
            "#!/bin/sh\nif [ \"$1\" = --version ]; then echo {version}; exit; fi\n\
             if [ \"$1 $2\" = 'plugin list' ]; then cat '{dir}/list'; exit; fi\n\
             echo \"$*\" >> '{dir}/told'\n[ -f '{dir}/after' ] && mv '{dir}/after' '{dir}/list'\n\
             exit 0\n"
        );
        let binary = home.join("agent");
        loft_config::write_program(&binary, &script).unwrap();
        let env = [
            ("PATH", "/usr/bin:/bin".into()),
            ("HOME", plugins::text_of(home)),
        ];
        let env = env.map(|(name, value)| (name.to_owned(), value));
        of(id, binary, &Arc::new(HashMap::from(env)), home).unwrap()
    }

    fn told(home: &Path) -> String {
        let told = std::fs::read_to_string(home.join("told")).unwrap_or_default();
        _ = std::fs::remove_file(home.join("told"));
        told
    }

    fn write(home: &Path, text: &str) {
        let folder = home.join(".config/opencode");
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join("opencode.json"), text).unwrap();
    }

    fn says(home: &Path) -> String {
        std::fs::read_to_string(home.join(".config/opencode/opencode.json")).unwrap()
    }

    fn pick(id: &str) -> Pick {
        Pick {
            id: id.into(),
            folder: None,
        }
    }

    const MINE: &str = r#"{
  // mine
  "plugin": [
    "a-plugin@1.0.0", // pinned
    ["b-plugin", { "key": "sk-1" }],
    "-not-this", "@me/c"
  ],
  "mcp": { "one": { "type": "local", "command": ["x"] } }
}
"#;

    #[test]
    fn a_plugin_of_opencodes_that_is_off_is_kept_as_it_was_written() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path();
        let agent = agent(HarnessId::OPENCODE, home, "1.19.6");
        write(home, MINE);
        let has = || {
            let all = agent.setup(&[]).unwrap().plugins.into_iter();
            all.map(|one| (one.id, one.version.unwrap_or_default(), one.is_on))
                .collect::<Vec<_>>()
        };
        let is = |id: &str, version: &str, is_on| (id.to_owned(), version.to_owned(), is_on);
        let (a, b) = (
            is("a-plugin@1.0.0", "1.0.0", true),
            is("b-plugin", "", true),
        );
        let c = is("@me/c", "", true);
        assert_eq!(has(), [c.clone(), a.clone(), b]);
        let b = read("b-plugin", true);
        agent.turn(Thing::Plugin(&b), false).unwrap();
        assert!(!says(home).contains("sk-1") && says(home).contains("// mine"));
        assert_eq!(has(), [c, a, is("b-plugin", "", false)], "in its place");
        assert!(says(home).contains("// pinned"));
        let kept = home.join("opencode-off.json");
        use std::os::unix::fs::PermissionsExt as _;
        let mode = std::fs::metadata(&kept).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);

        // Off twice loses nothing; its version changes where it is kept.
        agent.turn(Thing::Plugin(&b), false).unwrap();
        agent.update(&b, &pick("b-plugin@2.0.0")).unwrap();
        agent
            .update(&read("a-plugin@1.0.0", true), &pick("a-plugin@1.1.0"))
            .unwrap();
        let b = read("b-plugin@2.0.0", false);
        agent.turn(Thing::Plugin(&b), true).unwrap();
        assert!(!kept.exists());
        let settings = Settings::read(&home.join(".config/opencode/opencode.json"));
        let settings = settings.unwrap().unwrap().value()["plugin"].clone();
        let b = json!(["b-plugin@2.0.0", { "key": "sk-1" }]);
        assert_eq!(settings, json!(["-not-this", "@me/c", "a-plugin@1.1.0", b]));
        assert_eq!(told(home), "", "only its settings were changed");

        agent.remove(&read("b-plugin@2.0.0", true)).unwrap();
        assert!(!says(home).contains("sk-1") && !kept.exists());
        assert!(says(home).contains("// pinned"), "{}", says(home));
    }

    #[test]
    fn one_that_is_there_twice_comes_back_twice() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path();
        let agent = agent(HarnessId::OPENCODE, home, "1.19.6");
        write(home, r#"{"plugin": [["b", {"key": "sk-1"}], "a", "b"]}"#);
        let list = || {
            let settings = Settings::read(&home.join(".config/opencode/opencode.json"));
            settings.unwrap().unwrap().value()["plugin"].clone()
        };
        let b = read("b", true);
        agent.turn(Thing::Plugin(&b), false).unwrap();
        assert_eq!(list(), json!(["a"]));
        assert_eq!(agent.setup(&[]).unwrap().plugins.len(), 2);
        agent.turn(Thing::Plugin(&b), true).unwrap();
        assert_eq!(list(), json!(["a", ["b", {"key": "sk-1"}], "b"]));
        agent.update(&b, &pick("b@2.0.0")).unwrap();
        let both = json!(["a", ["b@2.0.0", {"key": "sk-1"}], "b@2.0.0"]);
        assert_eq!(list(), both);
        agent.remove(&read("b@2.0.0", true)).unwrap();
        assert_eq!(list(), json!(["a"]));
    }

    #[test]
    fn a_key_in_a_module_s_address_is_told_to_nobody() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path();
        let agent = agent(HarnessId::OPENCODE, home, "1.19.6");
        let list = json!([
            "foo@git+https://me:sk-1@host/foo.git#main",
            "foo@git+https://me:sk-2@host/foo.git#main",
            "https://sk-3@host/x.tgz?token=sk-4",
            "bar@github:me/bar",
        ]);
        write(home, &json!({ "plugin": list }).to_string());
        let plugins = agent.setup(&[]).unwrap().plugins;
        assert_eq!(plugins.len(), 4);
        assert!(!format!("{plugins:?}").contains("sk-"), "{plugins:?}");
        let has = |title: &str| plugins.iter().filter(|one| one.title == title).count();
        let all = ["foo", "bar", "https://host/x.tgz"].map(has);
        assert_eq!(all, [2, 1, 1]);
        let first = plugins.iter().find(|one| one.title == "foo").unwrap();
        assert_eq!(first.version.as_deref(), Some("git+https://host/foo.git"));
        // The very one, and it comes back as it was.
        agent.turn(Thing::Plugin(first), false).unwrap();
        let now = says(home);
        assert!(!now.contains("sk-1") && now.contains("sk-2"), "{now}");
        agent.turn(Thing::Plugin(first), true).unwrap();
        assert!(says(home).contains("me:sk-1@host/foo.git#main"));
    }

    #[test]
    fn what_is_kept_is_never_lost() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path();
        let agent = agent(HarnessId::OPENCODE, home, "1.19.6");
        write(home, MINE);
        // It can't be read, or not be written: the settings stay.
        let kept = home.join("opencode-off.json");
        for is_folder in [false, true] {
            if is_folder {
                std::fs::remove_file(&kept).unwrap();
                std::fs::create_dir(&kept).unwrap();
            } else {
                std::fs::write(&kept, "{oh").unwrap();
            }
            let b = read("b-plugin", true);
            assert!(agent.turn(Thing::Plugin(&b), false).is_err());
            assert_eq!(says(home), MINE);
        }
        // The rest is shown all the same.
        assert_eq!(agent.setup(&[]).unwrap().plugins.len(), 3);
    }

    #[test]
    fn an_entry_that_was_kept_already_stays_when_a_switch_fails_half_way() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path();
        let agent = agent(HarnessId::OPENCODE, home, "1.19.6");
        write(home, r#"{"plugin": ["b-plugin"]}"#);
        // (From another file, whose settings were written before the other's could be.)
        let other = json!({"file": home.join("other.json"), "list": "plugin", "entry": ["b-plugin", {"key": "sk-1"}]});
        std::fs::write(home.join("opencode-off.json"), json!([other]).to_string()).unwrap();
        let b = read("b-plugin", true);
        agent.turn(Thing::Plugin(&b), false).unwrap();
        agent.turn(Thing::Plugin(&b), true).unwrap();
        let back = std::fs::read_to_string(home.join("other.json")).unwrap();
        assert!(back.contains("sk-1") && says(home).contains("b-plugin"));
    }

    #[test]
    fn what_can_t_be_read_is_said_in_a_sentence() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path();
        let agent = agent(HarnessId::OPENCODE, home, "1.19.6");
        let off = || {
            let skill = SkillAt {
                name: "tidy".into(),
                folder: home.join("tidy"),
            };
            agent
                .turn(Thing::Skill(&skill), false)
                .unwrap_err()
                .to_string()
        };
        write(home, r#"{"key": "sk-1""#);
        let why = "Aere can’t read opencode.json: it isn’t valid JSON.";
        assert_eq!(off(), why);
        assert_eq!(agent.setup(&[]).unwrap_err().to_string(), why);
        write(home, r#"{"permission": "ask"}"#);
        let why = "“permission” in the settings isn’t what Aere expects, so nothing was changed.";
        assert_eq!(off(), why);
        assert_eq!(says(home), r#"{"permission": "ask"}"#);
    }

    #[test]
    fn a_server_and_a_skill_of_opencodes_are_switched_in_its_settings() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path();
        let skill = SkillAt {
            name: "tidy".into(),
            folder: home.join("tidy"),
        };
        let skills = std::slice::from_ref(&skill);
        for version in ["1.19.6", "v2.0.0-beta.3", "2.7.0"] {
            let agent = agent(HarnessId::OPENCODE, home, version);
            write(home, MINE);
            agent.turn(Thing::Server("one"), false).unwrap();
            agent.turn(Thing::Skill(&skill), false).unwrap();
            agent.turn(Thing::Skill(&skill), false).unwrap();
            let setup = agent.setup(skills).unwrap();
            assert_eq!(setup.servers_off, BTreeSet::from(["one".to_owned()]));
            assert_eq!(setup.skills_off, BTreeSet::from([skill.folder.clone()]));
            assert_eq!(says(home).matches("tidy").count(), 1);
            let is_new = says(home).contains("\"permissions\"");
            assert_eq!(is_new, version != "1.19.6", "{version}");
            agent.turn(Thing::Server("one"), true).unwrap();
            agent.turn(Thing::Skill(&skill), true).unwrap();
            let setup = agent.setup(skills).unwrap();
            assert!(setup.servers_off.is_empty() && setup.skills_off.is_empty());
            assert!(says(home).contains("// mine"));
        }
        let agent = agent(HarnessId::OPENCODE, home, "2.7.0");
        assert!(agent.turn(Thing::Server("gone"), false).is_err());
        agent.install(&pick("@me/d@1")).unwrap();
        agent.update(&read("@me/c", true), &pick("@me/c")).unwrap();
        assert_eq!(told(home), "plugin add @me/d@1\nplugin update @me/c\n");
        let agent = super::tests::agent(HarnessId::OPENCODE, home, "1.19.6");
        agent.install(&pick("@me/d@1")).unwrap();
        assert_eq!(told(home), "plugin @me/d@1 --global\n");
        assert!(agent.install(&pick("--x")).is_err());
        let agent = super::tests::agent(HarnessId::OPENCODE, home, "dev");
        let err = agent.install(&pick("x")).unwrap_err().to_string();
        assert_eq!(err, "Aere can’t tell which OpenCode this is.");
    }

    #[test]
    fn antigravity_is_asked_for_its_plugins() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path();
        let agent = agent(HarnessId::ANTIGRAVITY, home, "1.6.2");
        std::fs::write(home.join("list"), "No plugins installed.\n").unwrap();
        assert!(agent.setup(&[]).unwrap().plugins.is_empty());
        let list = json!([{"name": "one", "version": "1.0", "enabled": false, "path": "/p/one"}]);
        std::fs::write(home.join("after"), list.to_string()).unwrap();
        assert_eq!(agent.bring_over().unwrap().0.len(), 1);
        let plugins = agent.setup(&[]).unwrap().plugins;
        assert_eq!(plugins.len(), 1);
        assert_eq!(plugins[0].folder.as_deref(), Some("/p/one"));
        let new = Pick {
            id: "one".into(),
            folder: Some("/new/one".into()),
        };
        agent.update(&plugins[0], &new).unwrap();
        agent.turn(Thing::Server("s"), true).unwrap();
        agent.remove(&plugins[0]).unwrap();
        let is = "plugin import claude\nplugin install /new/one\nplugin disable one\n\
                  mcp enable s\nplugin uninstall one\n";
        assert_eq!(told(home), is);
        assert!(agent.install(&pick("one")).is_err());
        assert!(!agent.can_switch_skills());
    }
}
