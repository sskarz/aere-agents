// Changed for Aere Agents: new here.
//! What Codex has for all of its chats: its plugins, the apps of a ChatGPT
//! account and what is off, through its own app server, which writes its
//! `config.toml` itself and keeps whatever else is in there. Checked with
//! 0.180.0.

use crate::{Call, Limit, Refused, own, with_app_server};
use anyhow::{Context as _, Result, anyhow, bail};
use loft_harness::plugins::{
    self, FETCHES, Pick, Places, Plugins, Program, SIGNS_IN, SaidOf, Setup, SkillAt, Thing, WAIT,
    checked, name_of,
};
use loft_protocol::{AgentExtra, AgentPlugin, ExtraKind, ServerFrom, ServerState};
use serde_json::{Value, json};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

/// OpenAI's own marketplace. It comes to this computer by itself.
const MARKET: &str = "openai-curated";

pub struct CodexPlugins {
    program: Program,
    home: PathBuf,
    /// `~/.codex`
    folder: PathBuf,
}

/// When which Codex didn't say a word about the apps of an account. (Each read would wait for it.)
static SILENT: Mutex<Vec<(PathBuf, Instant)>> = Mutex::new(Vec::new());
const SILENT_FOR: Duration = Duration::from_secs(600);

fn is_silent(binary: &Path) -> bool {
    let mut silent = SILENT.lock().unwrap_or_else(PoisonError::into_inner);
    silent.retain(|(_, since)| since.elapsed() < SILENT_FOR);
    silent.iter().any(|(it, _)| it == binary)
}

impl CodexPlugins {
    pub fn of(binary: PathBuf, env: &Arc<HashMap<String, String>>) -> Option<Self> {
        let set = |name: &str| env.get(name).filter(|value| !value.is_empty());
        let home = PathBuf::from(set("HOME").or_else(|| set("USERPROFILE"))?);
        let folder = set("CODEX_HOME").map(PathBuf::from);
        Some(Self {
            program: Program {
                agent: "Codex",
                binary,
                env: env.clone(),
                without: &[],
            },
            folder: folder.unwrap_or_else(|| home.join(".codex")),
            home,
        })
    }

    /// Asks a Codex of its own, with no chat in it. `what`: "add GitHub".
    fn asks<T>(
        &self,
        what: &str,
        limit: Duration,
        talk: impl FnOnce(&mut Call) -> Result<T>,
    ) -> Result<T> {
        let Program { binary, env, .. } = &self.program;
        with_app_server(binary, env, Limit::Each(limit), talk).map_err(|err| {
            if err.is::<Said>() {
                return err;
            }
            let why = match err.downcast_ref::<Refused>() {
                // (Codex's own words.)
                Some(refused) => refused.message().to_owned(),
                None => format!("{err:#}"),
            };
            let why = loft_harness::modes::line(&why, 300);
            let end = if why.ends_with('.') { "" } else { "." };
            anyhow!("Codex couldn’t {what}: {why}{end}")
        })
    }

    /// It installs from its own copy of a marketplace, which may be older than what the person was shown. (OpenAI's keeps up by itself.) One
    /// that is no repository has nothing to fetch, and one that can't be fetched now is what it was: with a Codex of its own, which may still be
    /// at it when nobody waits any more.
    fn fetch_market(&self, plugin: &AgentPlugin) {
        if let Some(market) = plugin.marketplace.as_deref().filter(|it| *it != MARKET) {
            _ = self.asks("read the marketplace again", WAIT, |call| {
                call("marketplace/upgrade", json!({ "marketplaceName": market }))
            });
        }
    }

    fn writes(&self, what: &str, path: String, is_on: bool) -> Result<()> {
        let edit = json!({ "keyPath": path, "value": is_on, "mergeStrategy": "upsert" });
        self.asks(what, WAIT, |call| {
            call("config/value/write", edit)??;
            Ok(())
        })
    }

    /// With the files it runs: a copy of its own of each plugin.
    fn placed(&self, plugin: AgentPlugin) -> AgentPlugin {
        let is_odd = |name: &str| name.contains(['/', '\\']) || name.starts_with('.');
        let Some(market) = plugin.marketplace.as_deref() else {
            return plugin;
        };
        if is_odd(market) || is_odd(&plugin.slug) {
            return plugin;
        }
        let place = self.folder.join("plugins/cache").join(market);
        let place = place.join(&plugin.slug);
        let there = std::fs::read_dir(&place).into_iter().flatten().flatten();
        let names = there.map(|one| one.file_name().to_string_lossy().into_owned());
        let versions: Vec<String> = names.filter(|name| !name.starts_with('.')).collect();
        let is = |wanted: &str| versions.iter().find(|name| *name == wanted);
        // (Of several, only the one it says it has. "local": of a marketplace
        // that is a folder here.)
        let version = match &versions[..] {
            [only] => Some(only),
            _ => plugin.version.as_deref().and_then(is).or(is("local")),
        };
        match version {
            Some(version) => AgentPlugin {
                folder: Some(plugins::text_of(&place.join(version))),
                is_marketplace_folder: false,
                ..plugin
            },
            None => plugin,
        }
    }
}

/// A sentence that is said as it is.
#[derive(Debug, thiserror::Error)]
#[error("{0}")]
struct Said(String);

fn text(value: &Value) -> Option<String> {
    let text = value.as_str().filter(|text| !text.is_empty())?;
    Some(text.to_owned())
}

/// What it says for people, on one line of at most `most` characters.
fn line(value: &Value, most: usize) -> Option<String> {
    let line = loft_harness::modes::line(value.as_str()?, most);
    (!line.is_empty()).then_some(line)
}

/// The ones that are installed: from the marketplaces on this computer, and
/// any other that its settings name.
fn plugins_in(answer: &Value, settings: &Value) -> Vec<AgentPlugin> {
    let markets = answer["marketplaces"].as_array().into_iter().flatten();
    let there = markets.flat_map(|one| one["plugins"].as_array().into_iter().flatten());
    let mut seen = HashSet::new();
    let mut all: Vec<AgentPlugin> = Vec::new();
    for one in there.filter(|one| one["installed"] == true) {
        let Some(id) = one["id"].as_str().filter(|id| seen.insert(*id)) else {
            continue;
        };
        let version = text(&one["localVersion"]).or_else(|| text(&one["version"]));
        let is_on = one["enabled"].as_bool().unwrap_or(true);
        let look = &one["interface"];
        let source = &one["source"];
        let is_local = source["type"] == "local";
        let folder = is_local.then(|| text(&source["path"])).flatten();
        all.push(AgentPlugin {
            title: line(&look["displayName"], 100).unwrap_or_default(),
            summary: line(&look["shortDescription"], 1_000).unwrap_or_default(),
            is_marketplace_folder: folder.is_some(),
            folder,
            ..plugins::plugin(id, version.as_deref(), is_on)
        });
    }
    let named = settings["plugins"].as_object().into_iter().flatten();
    for (id, entry) in named.filter(|(id, _)| !seen.contains(id.as_str())) {
        let is_on = entry["enabled"].as_bool().unwrap_or(true);
        all.push(plugins::plugin(id, None, is_on));
    }
    all
}

/// The apps the person connected in ChatGPT.
fn apps_in(answer: &Value, settings: &Value) -> Vec<AgentExtra> {
    let apps = answer["data"].as_array().into_iter().flatten();
    let own = |id: &str| settings["apps"][id]["enabled"].as_bool();
    let theirs = apps.filter(|app| app["isAccessible"] == true);
    let read = |app: &Value| {
        let id = text(&app["id"])?;
        let is_on = app["isEnabled"].as_bool().or_else(|| own(&id));
        Some(AgentExtra {
            kind: ExtraKind::App,
            name: line(&app["name"], 100).unwrap_or_else(|| id.clone()),
            line: line(&app["description"], 1_000).unwrap_or_default(),
            is_on: Some(is_on.unwrap_or(true)),
            file: None,
            key: id,
        })
    };
    theirs.filter_map(read).collect()
}

fn really(file: &Path) -> PathBuf {
    loft_config::canonicalize(file).unwrap_or_else(|_| file.to_path_buf())
}

fn skills_off(answer: &Value, skills: &[SkillAt]) -> BTreeSet<PathBuf> {
    let data = answer["data"].as_array().into_iter().flatten();
    let all = data.flat_map(|one| one["skills"].as_array().into_iter().flatten());
    let off = all.filter(|one| one["enabled"] == false);
    let off = off.filter_map(|one| one["path"].as_str());
    let off: HashSet<PathBuf> = off.map(|path| really(Path::new(path))).collect();
    let theirs = skills.iter().filter(|it| off.contains(&really(&it.file())));
    theirs.map(|skill| skill.folder.clone()).collect()
}

/// A name as one step of a path into its settings, whatever is in it.
fn step(name: &str) -> String {
    format!("\"{}\"", name.replace('\\', "\\\\").replace('"', "\\\""))
}

/// (Without "local" it asks OpenAI for its own marketplace, which can take
/// minutes.)
fn list(call: &mut Call) -> Result<Value> {
    call("plugin/list", json!({ "marketplaceKinds": ["local"] }))?
}

fn install(call: &mut Call, plugin: &AgentPlugin) -> Result<()> {
    let said = list(call)?;
    let mut markets = said["marketplaces"].as_array().into_iter().flatten();
    let name = plugin.marketplace.as_deref().unwrap_or_default();
    let market = markets.find(|one| one["name"] == name);
    let Some(path) = market.and_then(|one| one["path"].as_str()) else {
        bail!(Said(match name {
            MARKET => "Codex hasn’t fetched its marketplace yet. Sign in to Codex and start a \
                 chat once, then try again."
                .to_owned(),
            _ => format!("Codex doesn’t have the marketplace {name} any more."),
        }));
    };
    let which = json!({ "pluginName": plugin.slug, "marketplacePath": path });
    call("plugin/install", which)??;
    Ok(())
}

impl Plugins for CodexPlugins {
    fn places(&self) -> Places {
        Places {
            skills: vec![self.home.join(".agents/skills"), self.folder.join("skills")],
            commands: Vec::new(),
            helpers: Vec::new(),
            instructions: self.folder.join("AGENTS.md"),
            own_plugins: None,
        }
    }

    fn setup(&self, skills: &[SkillAt]) -> Result<Setup> {
        self.asks("list its plugins", Duration::from_secs(30), |call| {
            let plugins = list(call)?;
            let mut said = call("config/read", json!({}))??;
            let settings = said["config"].take();
            let folder = loft_config::ask_dir()?;
            let owned = call("skills/list", json!({ "cwds": [folder] }))??;
            // (Only with a ChatGPT account, and not in every Codex: the page
            // does without. Last, for one that never says.)
            let binary = &self.program.binary;
            let apps = match is_silent(binary) {
                true => None,
                false => {
                    let said = call("app/list", json!({}));
                    if said.is_err() {
                        let mut silent = SILENT.lock().unwrap_or_else(PoisonError::into_inner);
                        silent.push((binary.clone(), Instant::now()));
                    }
                    said.ok().and_then(Result::ok)
                }
            };
            let apps = apps.unwrap_or_default();
            let servers = settings["mcp_servers"].as_object().into_iter().flatten();
            let off = servers.filter(|(_, server)| server["enabled"] == false);
            let plugins = plugins_in(&plugins, &settings).into_iter();
            Ok(Setup {
                plugins: plugins.map(|plugin| self.placed(plugin)).collect(),
                servers_off: off.map(|(name, _)| name.clone()).collect(),
                skills_off: skills_off(&owned, skills),
                apps: apps_in(&apps, &settings),
            })
        })
    }

    fn ask_servers(&self) -> Result<Option<Vec<SaidOf>>> {
        let args = ["mcp", "list", "--json"];
        let said = self.program.says(&args, "list its servers", WAIT)?;
        let list = plugins::list_in(&said).context("Aere can’t read Codex’s list of servers.")?;
        // (It lists its plugins' as if they were the person's, and doesn't
        // say whose they are.)
        let own = own::servers(&self.program.binary, &self.program.env)?;
        let is_own = |name: &str| own.iter().any(|one| one.name == name);
        let read = |one: &Value| {
            let name = text(&one["name"])?;
            Some(SaidOf {
                is_remote: one["transport"]["url"].is_string(),
                from: is_own(&name).then_some(ServerFrom::Settings),
                state: match one["auth_status"] == "not_logged_in" {
                    true => ServerState::NeedsSignIn,
                    false => ServerState::Unknown,
                },
                name,
            })
        };
        Ok(Some(list.iter().filter_map(read).collect()))
    }

    fn names_of(&self, skill: &SkillAt) -> Vec<String> {
        vec![skill.file().to_string_lossy().into_owned()]
    }

    fn turn(&self, thing: Thing, is_on: bool) -> Result<()> {
        let what = thing.turned(is_on);
        let path = match thing {
            Thing::Plugin(plugin) => format!("plugins.{}.enabled", step(&plugin.id)),
            Thing::Server(name) => format!("mcp_servers.{}.enabled", step(name)),
            Thing::App(id, _) => format!("apps.{}.enabled", step(id)),
            Thing::Skill(skill) => {
                let which = json!({ "path": skill.file(), "enabled": is_on });
                return self.asks(&what, WAIT, |call| {
                    call("skills/config/write", which)??;
                    Ok(())
                });
            }
        };
        self.writes(&what, path, is_on)
    }

    fn install(&self, pick: &Pick) -> Result<()> {
        let plugin = plugins::plugin(checked(&pick.id)?, None, true);
        let what = format!("add {}", name_of(&plugin));
        self.fetch_market(&plugin);
        self.asks(&what, FETCHES, |call| install(call, &plugin))
    }

    fn update(&self, plugin: &AgentPlugin, _: &Pick) -> Result<()> {
        let what = format!("update {}", name_of(plugin));
        self.fetch_market(plugin);
        let done = self.asks(&what, FETCHES, |call| install(call, plugin));
        // (Installing turns it on, also when it says that it failed.)
        match plugin.is_on {
            true => done,
            false => done.and(self.turn(Thing::Plugin(plugin), false)),
        }
    }

    fn remove(&self, plugin: &AgentPlugin) -> Result<()> {
        let what = format!("remove {}", name_of(plugin));
        self.asks(&what, WAIT, |call| {
            call("plugin/uninstall", json!({ "pluginId": plugin.id }))??;
            Ok(())
        })
    }

    fn add_marketplace(&self, source: &str) -> Result<()> {
        let source = json!({ "source": checked(source)? });
        self.asks("add the marketplace", FETCHES, |call| {
            call("marketplace/add", source)??;
            Ok(())
        })
    }

    fn sign_in(&self, server: &str, is_over: &dyn Fn() -> bool) -> Result<()> {
        let args = ["mcp", "login", "--", server];
        let what = format!("sign in to {server}");
        self.program
            .says_until(&args, &what, SIGNS_IN, is_over)
            .map(|_| ())
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    /// A stand-in for its app server: `<method with a dash>.json` is the
    /// answer to each, and all it is asked goes into `told`.
    fn codex(home: &Path) -> CodexPlugins {
        let dir = home.display();
        let script = format!(
            r#"#!/bin/sh
if [ "$1" = mcp ]; then echo 'WARNING: x'; cat '{dir}/mcp.json'; exit; fi
while read -r line; do
  id=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9]*\).*/\1/p')
  method=$(printf '%s' "$line" | sed -n 's/.*"method":"\([^"]*\)".*/\1/p' | tr / -)
  [ -n "$id" ] || continue
  printf '%s\n' "$line" >> '{dir}/told'
  if [ -f "{dir}/$method.ends" ]; then exit; fi
  if [ -f "{dir}/$method.json" ]; then echo "{{\"id\":$id,\"result\":$(cat "{dir}/$method.json")}}"
  elif [ -f "{dir}/$method.no" ]; then echo "{{\"id\":$id,\"error\":{{\"code\":-1,\"message\":\"$(cat "{dir}/$method.no")\"}}}}"
  else echo "{{\"id\":$id,\"result\":{{}}}}"; fi
done
"#
        );
        let binary = home.join("codex");
        loft_config::write_program(&binary, &script).unwrap();
        let env = [
            ("PATH", "/usr/bin:/bin".into()),
            ("HOME", plugins::text_of(home)),
        ];
        let env = env.map(|(name, value)| (name.to_owned(), value));
        CodexPlugins::of(binary, &Arc::new(HashMap::from(env))).unwrap()
    }

    fn says(home: &Path, method: &str, answer: &Value) {
        std::fs::write(home.join(format!("{method}.json")), answer.to_string()).unwrap();
    }

    /// What it was asked since the last time, as "method params".
    fn told(home: &Path) -> Vec<String> {
        let told = std::fs::read_to_string(home.join("told")).unwrap_or_default();
        _ = std::fs::remove_file(home.join("told"));
        let lines = told.lines().map(|line| serde_json::from_str(line).unwrap());
        let lines = lines.filter(|line: &Value| line["method"] != "initialize");
        let said = |line: Value| {
            let params = in_order(&line["params"]);
            format!("{} {params}", line["method"].as_str().unwrap())
        };
        lines.map(said).collect()
    }

    /// (Whether a map keeps the order it was made in is the build's choice.)
    fn in_order(value: &Value) -> String {
        match value {
            Value::Object(all) => {
                let all: std::collections::BTreeMap<_, _> = all.iter().collect();
                let all = all
                    .iter()
                    .map(|(key, value)| format!("{key:?}:{}", in_order(value)));
                format!("{{{}}}", all.collect::<Vec<_>>().join(","))
            }
            Value::Array(all) => {
                let all: Vec<_> = all.iter().map(in_order).collect();
                format!("[{}]", all.join(","))
            }
            other => other.to_string(),
        }
    }

    #[test]
    fn what_codex_has_is_read_from_its_app_server() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path();
        let codex = codex(home);
        let folder = home.join("skill-a");
        let cache = home.join(".codex/plugins/cache/acme/github");
        std::fs::create_dir_all(cache.join("1.2.0")).unwrap();
        std::fs::create_dir_all(cache.join("1.1.0")).unwrap();
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join("SKILL.md"), "x").unwrap();
        let look = json!({"displayName": "GitHub", "shortDescription": "Pull requests"});
        let from = json!({"type": "local", "path": "/m/github"});
        let there = json!([
            {"id": "github@acme", "installed": true, "enabled": false, "localVersion": "1.2.0",
             "interface": look, "source": from},
            {"id": "other@acme", "installed": false},
            {"id": "far@acme", "installed": true, "version": "3.0", "source": from},
        ]);
        let list = json!({"marketplaces": [{"name": "acme", "path": "/m", "plugins": there}]});
        says(home, "plugin-list", &list);
        let settings = json!({
            "plugins": {"github@acme": {"enabled": true}, "alone@x": {"enabled": false}},
            "mcp_servers": {"one": {"command": "x", "enabled": false}, "two": {"command": "y"}},
            "apps": {"cal": {"enabled": false}},
        });
        says(home, "config-read", &json!({ "config": settings }));
        let owned = json!([{"skills": [{"path": folder.join("SKILL.md"), "enabled": false}]}]);
        says(home, "skills-list", &json!({ "data": owned }));
        let apps = json!([
            {"id": "mail", "name": "Mail", "isAccessible": true, "isEnabled": true},
            {"id": "cal", "isAccessible": true},
            {"id": "not", "isAccessible": false},
        ]);
        says(home, "app-list", &json!({ "data": apps }));
        let skill = SkillAt {
            name: "a".into(),
            folder: folder.clone(),
        };
        let setup = codex.setup(std::slice::from_ref(&skill)).unwrap();
        let about = |one: &AgentPlugin| {
            let folder = one.folder.clone().unwrap_or_default();
            let folder = folder.rsplit('/').next().unwrap().to_owned();
            (one.id.clone(), one.title.clone(), one.is_on, folder)
        };
        let is = |id: &str, title: &str, is_on, folder: &str| {
            (id.to_owned(), title.to_owned(), is_on, folder.to_owned())
        };
        let all: Vec<_> = setup.plugins.iter().map(about).collect();
        let has = [
            is("github@acme", "GitHub", false, "1.2.0"),
            is("far@acme", "", true, "github"),
            is("alone@x", "", false, ""),
        ];
        assert_eq!(all, has);
        assert!(!setup.plugins[0].is_marketplace_folder);
        assert!(setup.plugins[1].is_marketplace_folder);
        assert_eq!(setup.servers_off, BTreeSet::from(["one".to_owned()]));
        assert_eq!(setup.skills_off, BTreeSet::from([folder]));
        let apps = setup.apps.iter().map(|app| (&*app.name, app.is_on));
        let apps: Vec<_> = apps.collect();
        assert_eq!(apps, [("Mail", Some(true)), ("cal", Some(false))]);
        // One without an account says no to that: the rest is still there.
        std::fs::remove_file(home.join("app-list.json")).unwrap();
        std::fs::write(home.join("app-list.no"), "no account").unwrap();
        assert_eq!(codex.setup(&[]).unwrap().plugins.len(), 3);
        // Neither does one that never says it: it isn't asked again for a while.
        let asked = |told: Vec<String>| told.iter().any(|one| one.starts_with("app/list"));
        assert!(asked(told(home)));
        std::fs::write(home.join("app-list.ends"), "").unwrap();
        for is_asked in [true, false] {
            let setup = codex.setup(&[]).unwrap();
            assert_eq!((setup.plugins.len(), setup.apps.len()), (3, 0));
            assert_eq!(asked(told(home)), is_asked);
        }
    }

    #[test]
    fn codex_changes_its_own_settings() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path();
        let codex = codex(home);
        let plugin = plugins::plugin("github@acme", Some("1.0"), false);
        codex.turn(Thing::Plugin(&plugin), true).unwrap();
        let written = |path: &str, is_on: bool| {
            let edit = json!({"keyPath": path, "mergeStrategy": "upsert", "value": is_on});
            format!("config/value/write {}", in_order(&edit))
        };
        let path = "plugins.\"github@acme\".enabled";
        assert_eq!(told(home), [written(path, true)]);
        codex.turn(Thing::Server("a\"b"), false).unwrap();
        let odd = "mcp_servers.\"a\\\"b\".enabled";
        assert_eq!(told(home), [written(odd, false)]);
        let skill = SkillAt {
            name: "a".into(),
            folder: "/s/a".into(),
        };
        codex.turn(Thing::Skill(&skill), false).unwrap();
        let which = json!({"path": "/s/a/SKILL.md", "enabled": false});
        assert_eq!(
            told(home),
            [format!("skills/config/write {}", in_order(&which))]
        );

        // An update keeps it off, and fetches the marketplace first.
        let pick = Pick {
            id: "github@acme".into(),
            folder: None,
        };
        let market = json!([{"name": "acme", "path": "/m", "plugins": []}]);
        says(home, "plugin-list", &json!({ "marketplaces": market }));
        codex.update(&plugin, &pick).unwrap();
        let told = told(home);
        let methods = told.iter().map(|one| one.split(' ').next().unwrap());
        let methods: Vec<_> = methods.collect();
        let is = [
            "marketplace/upgrade",
            "plugin/list",
            "plugin/install",
            "config/value/write",
        ];
        assert_eq!(methods, is);
        assert!(told[2].contains(r#""pluginName":"github""#), "{}", told[2]);

        // One that can't be fetched now is what it was.
        std::fs::write(home.join("marketplace-upgrade.no"), "not a repository").unwrap();
        codex.install(&pick).unwrap();

        // What is wrong is said in a sentence, and one that was off is off all the same.
        std::fs::write(home.join("plugin-install.no"), "no room").unwrap();
        _ = self::told(home);
        let err = codex.update(&plugin, &pick).unwrap_err().to_string();
        assert_eq!(err, "Codex couldn’t update github: no room.");
        let last = self::told(home).pop().unwrap();
        assert!(last.starts_with("config/value/write"), "{last}");
        let err = codex.install(&pick).unwrap_err().to_string();
        assert_eq!(err, "Codex couldn’t add github: no room.");
        let pick = |id: &str| Pick {
            id: id.into(),
            folder: None,
        };
        let err = codex.install(&pick("x@openai-curated")).unwrap_err();
        let err = err.to_string();
        assert!(err.starts_with("Codex hasn’t fetched its marketplace yet."));
        let err = codex.install(&pick("x@gone")).unwrap_err().to_string();
        assert_eq!(err, "Codex doesn’t have the marketplace gone any more.");
    }

    #[test]
    fn a_plugins_server_is_not_the_persons() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path();
        let codex = codex(home);
        let layer = json!({"name": {"type": "user"},
            "config": {"mcp_servers": {"one": {"command": "x"}, "web": {"url": "https://a.example"}}}});
        says(
            home,
            "config-read",
            &json!({"config": {}, "layers": [layer]}),
        );
        let web = json!({"type": "streamable_http", "url": "https://a.example"});
        let list = json!([
            {"name": "one", "transport": {"command": "x"}, "auth_status": "unsupported"},
            {"name": "web", "transport": web, "auth_status": "not_logged_in"},
            {"name": "of-a-plugin", "transport": {"command": "x"}},
        ]);
        std::fs::write(home.join("mcp.json"), list.to_string()).unwrap();
        let all = codex.ask_servers().unwrap().unwrap();
        let all: Vec<_> = all
            .iter()
            .map(|one| (&*one.name, one.is_remote, one.from, &one.state))
            .collect();
        let own = Some(ServerFrom::Settings);
        let has = [
            ("one", false, own, &ServerState::Unknown),
            ("web", true, own, &ServerState::NeedsSignIn),
            ("of-a-plugin", false, None, &ServerState::Unknown),
        ];
        assert_eq!(all, has);
    }
}
