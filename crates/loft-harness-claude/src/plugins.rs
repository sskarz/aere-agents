// Changed for Aere Agents: new here.
//! What Claude Code has for all of its chats. Its plugins go through its own
//! program; a server or a skill that is off is a line in `settings.json`, as
//! its documentation has it. Checked with 2.1.358.

use crate::SCRUBBED_ENV;
use anyhow::{Context as _, Result};
use loft_harness::jsonc::Settings;
use loft_harness::plugins::{
    self, FETCHES, Pick, Places, Plugins, Program, SIGNS_IN, SaidOf, Setup, SkillAt, Thing, WAIT,
    checked, name_of,
};
use loft_protocol::{AgentPlugin, ServerFrom, ServerState};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// Its own marketplace, and the repository that is.
const MARKET: &str = "claude-plugins-official";
const MARKETS_REPO: &str = "anthropics/claude-plugins-official";
/// Parts of Claude Code itself, which it lists as if they were plugins.
const BUILT_IN: &str = "builtin";
/// What the names of the account's connectors begin with.
pub const ACCOUNT: &str = "claude.ai ";

pub struct ClaudePlugins {
    program: Program,
    /// `~/.claude`
    folder: PathBuf,
}

impl ClaudePlugins {
    pub fn of(binary: PathBuf, env: &Arc<HashMap<String, String>>) -> Option<Self> {
        let set = |name: &str| env.get(name).filter(|value| !value.is_empty());
        let folder = match set("CLAUDE_CONFIG_DIR") {
            Some(folder) => PathBuf::from(folder),
            None => Path::new(set("HOME").or_else(|| set("USERPROFILE"))?).join(".claude"),
        };
        Some(Self {
            program: Program {
                agent: "Claude Code",
                binary,
                env: env.clone(),
                without: SCRUBBED_ENV,
            },
            folder,
        })
    }

    fn settings(&self) -> PathBuf {
        self.folder.join("settings.json")
    }

    fn lists(&self) -> Result<String> {
        let list = ["plugin", "list", "--json"];
        self.program.says(&list, "list its plugins", WAIT)
    }

    fn does(&self, args: &[&str], what: &str) -> Result<String> {
        self.program
            .says(&[&["plugin"], args].concat(), what, FETCHES)
    }
}

/// The person's own, for every folder: a project's are the project's, and
/// come only `with_projects`.
fn plugins_in(said: &str, with_projects: bool) -> Result<Vec<AgentPlugin>> {
    let list = plugins::list_in(said).context("Aere can’t read Claude Code’s list of plugins.")?;
    let is_own = |one: &&Value| with_projects || one["scope"] == "user";
    let own = list.iter().filter(is_own);
    let own = own.filter_map(|one| {
        let is_on = one["enabled"].as_bool().unwrap_or(true);
        let plugin = plugins::plugin(one["id"].as_str()?, one["version"].as_str(), is_on);
        (plugin.marketplace.as_deref() != Some(BUILT_IN)).then(|| AgentPlugin {
            folder: one["installPath"].as_str().map(str::to_owned),
            ..plugin
        })
    });
    Ok(own.collect())
}

/// A skill goes by its folder's name; one with another name in it answers to
/// that too.
pub fn names_of(skill: &SkillAt) -> Vec<String> {
    let folder = skill.folder_name();
    match folder == skill.name {
        true => vec![folder],
        false => vec![folder, skill.name.clone()],
    }
}

/// What `claude mcp list` prints: "name: target - ✔ Connected", a line each.
/// (Its targets may have a key in them: they are left out here.)
fn servers_in(said: &str) -> Vec<SaidOf> {
    let line = |line: &str| {
        let line = line.trim();
        if line.starts_with("Checking MCP") || line.starts_with("No MCP servers") {
            return None;
        }
        let (name, rest) = line.split_once(": ")?;
        // (A target may have a dash of its own: a mark follows this one.)
        let marks = |at: usize| {
            let mut after = rest[at + 3..].chars();
            let mark = after.next().is_some_and(|c| "✔✓!✘✗⏸⚠○-".contains(c));
            mark && after.find(|c| *c != '\u{fe0f}') == Some(' ')
        };
        let at = rest
            .match_indices(" - ")
            .map(|(at, _)| at)
            .find(|at| marks(*at));
        let (target, state) = match at {
            Some(at) => (&rest[..at], &rest[at + 3..]),
            None => (rest, ""),
        };
        let target = target.trim();
        let says = ["(HTTP)", "(SSE)", "(WS)", "(WebSocket)"];
        let is_remote = says.iter().any(|end| target.ends_with(end))
            || target.starts_with("http://")
            || target.starts_with("https://");
        Some(SaidOf {
            name: name.to_owned(),
            is_remote,
            from: match name {
                _ if name.starts_with(ACCOUNT) => Some(ServerFrom::Account),
                _ if name.starts_with("plugin:") => None,
                _ => Some(ServerFrom::Settings),
            },
            state: state_of(state),
        })
    };
    said.lines().filter_map(line).collect()
}

fn state_of(text: &str) -> ServerState {
    let lower = text.to_lowercase();
    let says = |word: &str| lower.contains(word);
    if says("connected") && !says("failed") {
        ServerState::Connected
    } else if says("needs auth") || says("authentication") {
        ServerState::NeedsSignIn
    } else if says("failed") && !says("disabled") {
        let why = text.split_once("— ").map_or("", |(_, why)| why);
        ServerState::Failed {
            why: loft_harness::modes::line(why, 240),
        }
    } else {
        ServerState::Unknown
    }
}

impl Plugins for ClaudePlugins {
    fn places(&self) -> Places {
        Places {
            skills: vec![self.folder.join("skills")],
            commands: vec![self.folder.join("commands")],
            helpers: vec![(self.folder.join("agents"), None)],
            instructions: self.folder.join("CLAUDE.md"),
            own_plugins: None,
        }
    }

    fn setup(&self, skills: &[SkillAt]) -> Result<Setup> {
        let said = self.lists()?;
        let settings = Settings::read(&self.settings()).context(UNREAD)?;
        let settings = settings.map(|own| own.value().clone()).unwrap_or_default();
        let denied = settings["deniedMcpServers"]
            .as_array()
            .into_iter()
            .flatten();
        let denied = denied.filter_map(|one| Some(one["serverName"].as_str()?.to_owned()));
        let is_off = |skill: &&SkillAt| {
            let mut names = names_of(skill).into_iter();
            names.any(|name| settings["skillOverrides"][&name] == "off")
        };
        let off = skills.iter().filter(is_off);
        Ok(Setup {
            plugins: plugins_in(&said, false)?,
            servers_off: denied.collect(),
            skills_off: off.map(|skill| skill.folder.clone()).collect(),
            apps: Vec::new(),
        })
    }

    fn all_plugins(&self) -> Result<Vec<AgentPlugin>> {
        plugins_in(&self.lists()?, true)
    }

    fn ask_servers(&self) -> Result<Option<Vec<SaidOf>>> {
        let list = ["mcp", "list"];
        let said = self.program.says(&list, "list its servers", WAIT)?;
        Ok(Some(servers_in(&said)))
    }

    fn names_of(&self, skill: &SkillAt) -> Vec<String> {
        names_of(skill)
    }

    fn turn(&self, thing: Thing, is_on: bool) -> Result<()> {
        let settings = || Settings::read_or_new(&self.settings()).context(UNREAD);
        match thing {
            Thing::Plugin(plugin) => {
                let word = if is_on { "enable" } else { "disable" };
                let args = [word, "--scope", "user", checked(&plugin.id)?];
                self.does(&args, &thing.turned(is_on))?;
            }
            Thing::Server(name) => {
                let mut settings = settings()?;
                // (Asked for twice, it is there once.)
                let list = ["deniedMcpServers"];
                settings.take(&list, |one| one["serverName"] == name)?;
                if !is_on {
                    settings.push(&list, json!({ "serverName": name }))?;
                }
                settings.save()?;
            }
            Thing::Skill(skill) => {
                let mut settings = settings()?;
                for name in names_of(skill) {
                    let at = ["skillOverrides", &name];
                    match is_on {
                        true => drop(settings.remove(&at)?),
                        false => settings.set(&at, Value::from("off"))?,
                    }
                }
                settings.save()?;
            }
            Thing::App(..) => anyhow::bail!("Claude Code can’t turn that off."),
        }
        Ok(())
    }

    fn install(&self, pick: &Pick) -> Result<()> {
        let id = checked(&pick.id)?;
        let plugin = plugins::plugin(id, None, true);
        // (It is there once someone opened it in Claude Code; here it is
        // added the first time.)
        if plugin.marketplace.as_deref() == Some(MARKET) {
            let list = ["plugin", "marketplace", "list", "--json"];
            let said = self.program.says(&list, "list its marketplaces", WAIT)?;
            if !said.contains(&format!("\"{MARKET}\"")) {
                self.add_marketplace(MARKETS_REPO)?;
            }
        }
        let what = format!("add {}", name_of(&plugin));
        self.does(&["install", "--scope", "user", id], &what)
            .map(|_| ())
    }

    fn update(&self, plugin: &AgentPlugin, _: &Pick) -> Result<()> {
        let id = checked(&plugin.id)?;
        // (Its own copy of the marketplace first: that says which version is
        // the newest.)
        if let Some(market) = &plugin.marketplace {
            let args = ["marketplace", "update", checked(market)?];
            _ = self.does(&args, "read the marketplace again");
        }
        let what = format!("update {}", name_of(plugin));
        self.does(&["update", "--scope", "user", id], &what)?;
        Ok(())
    }

    fn remove(&self, plugin: &AgentPlugin) -> Result<()> {
        let args = ["uninstall", "--scope", "user", checked(&plugin.id)?];
        self.does(&args, &format!("remove {}", name_of(plugin)))?;
        Ok(())
    }

    fn add_marketplace(&self, source: &str) -> Result<()> {
        let args = ["marketplace", "add", checked(source)?];
        self.does(&args, "add the marketplace").map(|_| ())
    }

    fn sign_in(&self, server: &str, is_over: &dyn Fn() -> bool) -> Result<()> {
        let args = ["mcp", "login", "--", server];
        let what = format!(
            "sign in to {}",
            server.strip_prefix(ACCOUNT).unwrap_or(server)
        );
        self.program
            .says_until(&args, &what, SIGNS_IN, is_over)
            .map(|_| ())
    }
}

const UNREAD: &str = "Aere can’t read Claude Code’s settings.";

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    /// A stand-in for its program: `<two of its words>.txt` is what it
    /// prints, and all it is told goes into `told`.
    fn claude(home: &Path) -> ClaudePlugins {
        let dir = home.display();
        let script = format!(
            "#!/bin/sh\necho \"$*\" >> '{dir}/told'\n\
             [ -f \"{dir}/$1 $2.no\" ] && {{ cat \"{dir}/$1 $2.no\" >&2; exit 1; }}\n\
             [ \"$2\" = marketplace ] && echo '[]' && exit\n\
             [ -f \"{dir}/$1 $2.txt\" ] && cat \"{dir}/$1 $2.txt\"\nexit 0\n"
        );
        let binary = home.join("claude");
        loft_config::write_program(&binary, &script).unwrap();
        let env = [
            ("PATH", "/usr/bin:/bin".to_owned()),
            ("HOME", home.to_string_lossy().into_owned()),
        ];
        let env = env.map(|(name, value)| (name.to_owned(), value));
        ClaudePlugins::of(binary, &Arc::new(HashMap::from(env))).unwrap()
    }

    fn told(home: &Path) -> Vec<String> {
        let told = std::fs::read_to_string(home.join("told")).unwrap_or_default();
        _ = std::fs::remove_file(home.join("told"));
        told.lines().map(str::to_owned).collect()
    }

    fn skill(folder: &str, name: &str) -> SkillAt {
        SkillAt {
            name: name.into(),
            folder: Path::new("/skills").join(folder),
        }
    }

    #[test]
    fn its_plugins_and_what_is_off() {
        let home = tempfile::tempdir().unwrap();
        let claude = claude(home.path());
        let list = json!([
            {"id": "tidy@acme", "scope": "user", "version": "1.2", "enabled": false,
             "installPath": "/there"},
            {"id": "of-a-project@acme", "scope": "project", "enabled": true},
            {"id": "remember@builtin", "scope": "user", "enabled": true},
        ]);
        let print = home.path().join("plugin list.txt");
        std::fs::write(&print, list.to_string()).unwrap();
        let skills = [
            skill("letters", "letters"),
            skill("sums", "maths"),
            skill("x", "x"),
        ];
        // Without settings nothing is off.
        let setup = claude.setup(&skills).unwrap();
        assert_eq!(setup.plugins.len(), 1);
        let plugin = &setup.plugins[0];
        assert_eq!((&*plugin.id, plugin.is_on), ("tidy@acme", false));
        assert_eq!(plugin.folder.as_deref(), Some("/there"));
        assert!(setup.servers_off.is_empty() && setup.skills_off.is_empty());

        let settings = home.path().join(".claude/settings.json");
        std::fs::create_dir_all(settings.parent().unwrap()).unwrap();
        let text = json!({
            "deniedMcpServers": [{"serverName": "files"}, {"serverUrl": "https://x"}],
            "skillOverrides": {"maths": "off", "x": "on"},
        });
        std::fs::write(&settings, text.to_string()).unwrap();
        let setup = claude.setup(&skills).unwrap();
        assert_eq!(setup.servers_off, ["files".to_owned()].into());
        assert_eq!(setup.skills_off, [PathBuf::from("/skills/sums")].into());

        // What can't be read is said without what is in it.
        std::fs::write(&settings, "{\"key\": \"secret\"").unwrap();
        let why = claude.setup(&skills).err().unwrap();
        assert_eq!(why.to_string(), UNREAD);
        assert!(!format!("{why:?}").contains("secret"), "{why:?}");
        assert!(claude.turn(Thing::Server("files"), false).is_err());
        let kept = std::fs::read_to_string(&settings).unwrap();
        assert_eq!(kept, "{\"key\": \"secret\"");
    }

    #[test]
    fn a_switch_changes_its_line_and_nothing_else() {
        let home = tempfile::tempdir().unwrap();
        let claude = claude(home.path());
        let settings = home.path().join(".claude/settings.json");
        let read = || -> Value {
            serde_json::from_str(&std::fs::read_to_string(&settings).unwrap()).unwrap()
        };
        // The first one makes the file.
        claude
            .turn(Thing::Server("claude.ai Slack"), false)
            .unwrap();
        claude
            .turn(Thing::Server("claude.ai Slack"), false)
            .unwrap();
        let right = json!({"deniedMcpServers": [{"serverName": "claude.ai Slack"}]});
        assert_eq!(read(), right);

        let own = json!({"model": "x", "deniedMcpServers": [{"serverUrl": "https://x"},
            {"serverName": "files"}], "skillOverrides": {"other": "off"}});
        std::fs::write(&settings, own.to_string()).unwrap();
        claude.turn(Thing::Server("files"), true).unwrap();
        let maths = skill("sums", "maths");
        claude.turn(Thing::Skill(&maths), false).unwrap();
        let right = json!({"model": "x", "deniedMcpServers": [{"serverUrl": "https://x"}],
            "skillOverrides": {"other": "off", "sums": "off", "maths": "off"}});
        assert_eq!(read(), right);
        claude.turn(Thing::Skill(&maths), true).unwrap();
        assert_eq!(read()["skillOverrides"], json!({"other": "off"}));
        assert!(told(home.path()).is_empty());

        let plugin = plugins::plugin("tidy@acme", None, true);
        claude.turn(Thing::Plugin(&plugin), false).unwrap();
        assert_eq!(told(home.path()), ["plugin disable --scope user tidy@acme"]);
        // Nothing that would be read as an option.
        let odd = plugins::plugin("--all", None, true);
        assert!(claude.turn(Thing::Plugin(&odd), false).is_err());
        assert!(claude.remove(&odd).is_err());
        assert!(told(home.path()).is_empty());
    }

    #[test]
    fn plugins_go_through_its_own_program() {
        let home = tempfile::tempdir().unwrap();
        let claude = claude(home.path());
        let pick = |id: &str| Pick {
            id: id.into(),
            folder: None,
        };
        claude
            .install(&pick("tidy@claude-plugins-official"))
            .unwrap();
        let right = [
            "plugin marketplace list --json",
            "plugin marketplace add anthropics/claude-plugins-official",
            "plugin install --scope user tidy@claude-plugins-official",
        ];
        assert_eq!(told(home.path()), right);
        claude.install(&pick("tidy@acme")).unwrap();
        let plugin = plugins::plugin("tidy@acme", None, true);
        claude.update(&plugin, &pick("tidy@acme")).unwrap();
        claude.remove(&plugin).unwrap();
        let right = [
            "plugin install --scope user tidy@acme",
            "plugin marketplace update acme",
            "plugin update --scope user tidy@acme",
            "plugin uninstall --scope user tidy@acme",
        ];
        assert_eq!(told(home.path()), right);
        std::fs::write(home.path().join("plugin install.no"), "It is gone.").unwrap();
        let why = claude.install(&pick("tidy@acme")).unwrap_err().to_string();
        assert_eq!(why, "Claude Code couldn’t add tidy: It is gone.");
    }

    #[test]
    fn what_it_says_of_its_servers() {
        let said = "Checking MCP server health…\n\n\
            claude.ai Gmail: https://mcp.example.com/a - ✔ Connected\n\
            claude.ai My Drive: https://mcp.example.com/b - ! Needs authentication\n\
            plugin:tidy:tasks: npx - y tasks - ✘ Failed to connect — no such program\n\
            files: run --key=secret - ⏸ Disabled\n\
            web: https://example.com (HTTP) - ✔ Connected\n";
        let servers = servers_in(said);
        let short = servers
            .iter()
            .map(|one| (&*one.name, one.from, one.is_remote));
        let right = [
            ("claude.ai Gmail", Some(ServerFrom::Account), true),
            ("claude.ai My Drive", Some(ServerFrom::Account), true),
            ("plugin:tidy:tasks", None, false),
            ("files", Some(ServerFrom::Settings), false),
            ("web", Some(ServerFrom::Settings), true),
        ];
        let short: Vec<_> = short.collect();
        assert_eq!(short, right);
        let states: Vec<_> = servers.into_iter().map(|one| one.state).collect();
        let why = "no such program".into();
        let right = [
            ServerState::Connected,
            ServerState::NeedsSignIn,
            ServerState::Failed { why },
            ServerState::Unknown,
            ServerState::Connected,
        ];
        assert_eq!(states, right);
    }
}
