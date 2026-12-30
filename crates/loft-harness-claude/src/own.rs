// Changed for Aere Agents: new here.
//! The MCP servers in the person's own settings for Claude Code
//! (`~/.claude.json`). Its own program changes them: it keeps much else in
//! that file, and several of it may be running. Checked with 2.1.358.

use super::SCRUBBED_ENV;
use anyhow::{Context as _, Result};
use loft_harness::SessionConfig;
use loft_harness::own::{MOST_SERVERS, OwnServer, Words, settings_file};
use loft_harness::process::Asked;
use loft_protocol::LeftOut;
use serde_json::{Map, Value, json};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

const WAIT: Duration = Duration::from_secs(30);
/// What it says of a change, at most.
const SAID: u64 = 8 << 10;

const WORDS: Words = Words {
    agent: "Claude Code",
    url: "url",
    environment: "env",
    headers: "headers",
    program: Some("stdio"),
    web: Some("http"),
    is_one_list: false,
};

fn file(env: &HashMap<String, String>) -> Option<PathBuf> {
    let set = |name: &str| env.get(name).filter(|value| !value.is_empty());
    let folder = set("CLAUDE_CONFIG_DIR")
        .or_else(|| set("HOME"))
        .or_else(|| set("USERPROFILE"));
    Some(Path::new(folder?).join(".claude.json"))
}

pub fn servers(env: &HashMap<String, String>) -> Result<Vec<OwnServer>> {
    let file = file(env).context("There is no home folder.")?;
    let Some(text) = settings_file(&file)? else {
        return Ok(Vec::new());
    };
    // (Not what is wrong with it: that could have some of it in it.)
    let all: Value =
        serde_json::from_str(&text).map_err(|_| anyhow::anyhow!("its settings are damaged"))?;
    let mut servers = WORDS.servers(&all["mcpServers"]);
    anyhow::ensure!(servers.len() <= MOST_SERVERS, "it has too many servers");
    if !servers.is_empty() {
        let settings = settings(env, &file);
        let off = off_in(&settings);
        for server in &mut servers {
            server.is_on &= !off.contains(&&*server.name);
        }
        let rules = rules(&settings);
        for server in servers.iter_mut().filter(|one| one.obstacle.is_none()) {
            server.obstacle = if !is_plain(&server.name) {
                Some("Claude Code couldn’t take one of that name back.".into())
            } else if rules.iter().any(|rule| is_about(rule, &server.name)) {
                Some("A rule or a hook in Claude Code’s settings is about it.".into())
            } else {
                None
            };
        }
    }
    Ok(servers)
}

/// It adds no others, though it has them when they are in its file.
fn is_plain(name: &str) -> bool {
    let is_one = |c: char| c.is_ascii_alphanumeric() || c == '-' || c == '_';
    !name.is_empty() && name.chars().all(is_one)
}

/// The person's settings for every folder. Those that can't be read aren't any
/// for Claude Code either.
fn settings(env: &HashMap<String, String>, file: &Path) -> Value {
    let set = env.get("CLAUDE_CONFIG_DIR").filter(|dir| !dir.is_empty());
    let folder = match (set, file.parent()) {
        (Some(dir), _) => PathBuf::from(dir),
        (None, Some(home)) => home.join(".claude"),
        (None, None) => return Value::Null,
    };
    let text = settings_file(&folder.join("settings.json")).ok().flatten();
    text.and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default()
}

/// The servers that are switched off there, by name.
pub fn off_in(settings: &Value) -> Vec<&str> {
    let denied = settings["deniedMcpServers"].as_array().into_iter();
    let names = denied.flatten().map(|one| one["serverName"].as_str());
    names.flatten().collect()
}

/// The person's permission rules, and what their hooks look for.
fn rules(settings: &Value) -> Vec<String> {
    let lists = ["allow", "ask", "deny"].map(|list| settings["permissions"][list].as_array());
    let rules = lists.into_iter().flatten().flatten();
    let mut rules: Vec<_> = rules
        .filter_map(|rule| Some(rule.as_str()?.to_owned()))
        .collect();
    looked_for(&settings["hooks"], &mut rules);
    rules
}

/// The tools a hook is for: its `matcher`, and an `if` of one.
fn looked_for(hooks: &Value, rules: &mut Vec<String>) {
    match hooks {
        Value::Array(list) => list.iter().for_each(|one| looked_for(one, rules)),
        Value::Object(object) => {
            for (key, value) in object {
                match value {
                    Value::String(text) if key == "matcher" || key == "if" => {
                        rules.push(text.clone())
                    }
                    _ => looked_for(value, rules),
                }
            }
        }
        _ => {}
    }
}

/// `mcp__one`, `mcp__one__write`, `mcp__one*`, and in a hook
/// `mcp__(one|two)__.*`: in a project its tools are called otherwise, and
/// the rule would count for nothing.
fn is_about(rule: &str, name: &str) -> bool {
    let Some((_, tools)) = rule.split_once("mcp__") else {
        return false;
    };
    let is_in_name = |c: char| c.is_ascii_alphanumeric() || c == '-' || c == '_';
    tools.match_indices(name).any(|(at, _)| {
        let (before, after) = (&tools[..at], &tools[at + name.len()..]);
        (before.ends_with("__") || !before.ends_with(is_in_name))
            && (after.starts_with("__") || !after.starts_with(is_in_name))
    })
}

pub fn add(binary: &Path, env: &HashMap<String, String>, server: &OwnServer) -> Result<()> {
    // It reads the server from us: others on this computer can see the
    // arguments of a program, and there may be a key in it.
    let args = [
        "mcp",
        "add-json",
        "--scope",
        "user",
        "--",
        &server.name,
        "-",
    ];
    change(binary, env, &args, Some(WORDS.entry(server).to_string()))
}

pub fn remove(binary: &Path, env: &HashMap<String, String>, server: &OwnServer) -> Result<()> {
    let args = ["mcp", "remove", "--scope", "user", "--", &server.name];
    change(binary, env, &args, None)
}

fn change(
    binary: &Path,
    env: &HashMap<String, String>,
    args: &[&str],
    says: Option<String>,
) -> Result<()> {
    use std::io::{Read as _, Write as _};
    let env = env.iter();
    let env = env.filter(|(name, _)| !SCRUBBED_ENV.contains(&name.as_str()));
    let mut cmd = std::process::Command::new(binary);
    cmd.args(args)
        .current_dir(loft_config::ask_dir()?)
        .env_clear()
        .envs(env)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    let mut child =
        Asked::spawn(&mut cmd).with_context(|| format!("spawn {}", binary.display()))?;
    let mut stdin = child.stdin.take().context("stdin")?;
    let stderr = child.stderr.take().context("stderr")?;
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        // (One that is gone has nothing to be told.)
        let _ = stdin.write_all(says.unwrap_or_default().as_bytes());
        drop(stdin);
        let mut said = Vec::new();
        let _ = stderr.take(SAID).read_to_end(&mut said);
        let _ = tx.send(said);
    });
    let said = rx.recv_timeout(WAIT).context("Claude Code didn’t answer")?;
    // (It says nothing more: it is as good as over.)
    let mut ended = child.try_wait()?;
    for _ in 0..100 {
        if ended.is_some() {
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
        ended = child.try_wait()?;
    }
    let said = String::from_utf8_lossy(&said);
    match ended {
        Some(status) if status.success() => Ok(()),
        _ => anyhow::bail!("Claude Code didn’t do it. {}", said.trim()),
    }
}

/// The settings that leave out what the project goes without, beside the
/// person's own (`--settings`): it takes that argument once.
/// `None`: nothing can be left out. Theirs is a file, whose text would be on a
/// command line then, or it can't be read.
pub fn left_out(cfg: &SessionConfig) -> Option<Map<String, Value>> {
    without(&cfg.extra_args, &cfg.given.without)
}

fn without(args: &[String], left_out: &LeftOut) -> Option<Map<String, Value>> {
    let mut settings = match own_settings(args) {
        None => Map::new(),
        Some(own) => serde_json::from_str(own).ok()?,
    };
    let LeftOut {
        servers,
        plugins,
        skills,
        // (What a ChatGPT account connects.)
        apps: _,
    } = left_out;
    if !servers.is_empty() {
        let list = settings.entry("deniedMcpServers").or_insert(json!([]));
        let servers = servers.iter().map(|name| json!({ "serverName": name }));
        list.as_array_mut()?.extend(servers);
    }
    for (key, names, off) in [
        ("enabledPlugins", plugins, json!(false)),
        ("skillOverrides", skills, json!("off")),
    ] {
        if !names.is_empty() {
            let all = settings.entry(key).or_insert(json!({})).as_object_mut()?;
            all.extend(names.iter().map(|name| (name.clone(), off.clone())));
        }
    }
    Some(settings)
}

/// Whether a chat that is started with `args` can go without `part`.
pub fn can_leave_out(args: &[String], part: &LeftOut) -> bool {
    part.apps.is_empty() && without(args, part).is_some()
}

fn own_settings(args: &[String]) -> Option<&str> {
    let at = args
        .iter()
        .rposition(|arg| arg == "--settings" || arg.starts_with("--settings="))?;
    match args[at].split_once('=') {
        Some((_, value)) => Some(value),
        None => args.get(at + 1).map(String::as_str),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env(home: &Path) -> HashMap<String, String> {
        let home = home.to_string_lossy().into_owned();
        HashMap::from([("HOME".to_owned(), home)])
    }

    #[test]
    fn its_own_servers_are_read_from_its_file() {
        let home = tempfile::tempdir().unwrap();
        let env = env(home.path());
        assert!(servers(&env).unwrap().is_empty(), "there is no file yet");
        let file = home.path().join(".claude.json");
        let text = json!({"mcpServers": {"one": {"command": "npx"}},
            "projects": {"/x": {"mcpServers": {"two": {"command": "npx"}}}}});
        std::fs::write(&file, text.to_string()).unwrap();
        let names = |env: &_| -> Vec<String> {
            let all = servers(env).unwrap().into_iter();
            all.map(|one| one.name).collect()
        };
        assert_eq!(names(&env), ["one"], "none of a folder's");
        std::fs::write(&file, "{\"token\": \"sk-1").unwrap();
        let why = format!("{:?}", servers(&env).unwrap_err());
        assert!(!why.contains("sk-1"), "{why}");

        let other = home.path().join("other");
        std::fs::create_dir(&other).unwrap();
        let mut env = env;
        env.insert(
            "CLAUDE_CONFIG_DIR".into(),
            other.to_string_lossy().into_owned(),
        );
        assert!(names(&env).is_empty());
    }

    #[test]
    fn one_it_couldnt_take_back_or_has_a_rule_for_stays() {
        let home = tempfile::tempdir().unwrap();
        let one = json!({"command": "npx"});
        let all = json!({"mcpServers": {"a b": one, "git": one, "github": one, "maps": one,
            "notes": one}});
        std::fs::write(home.path().join(".claude.json"), all.to_string()).unwrap();
        std::fs::create_dir(home.path().join(".claude")).unwrap();
        let rules = json!({"permissions": {"allow": ["Bash(ls)", "mcp__github__read"],
            "deny": ["mcp__notes"]},
            "hooks": {"PreToolUse": [{"matcher": "Write|mcp__maps__.*",
                "hooks": [{"type": "command", "command": "mcp__git"}]}]}});
        let file = home.path().join(".claude/settings.json");
        std::fs::write(file, rules.to_string()).unwrap();
        let all = servers(&env(home.path())).unwrap();
        let why = all.iter().map(|one| one.obstacle.as_deref());
        let rule = Some("A rule or a hook in Claude Code’s settings is about it.");
        let name = Some("Claude Code couldn’t take one of that name back.");
        assert_eq!(why.collect::<Vec<_>>(), [name, None, rule, rule, rule]);
    }

    #[test]
    fn one_that_is_switched_off_is_off() {
        let home = tempfile::tempdir().unwrap();
        let one = json!({"command": "npx"});
        // (Also one that has an obstacle anyway.)
        let all = json!({"mcpServers": {"a b": one, "git": one, "maps": one}});
        std::fs::write(home.path().join(".claude.json"), all.to_string()).unwrap();
        std::fs::create_dir(home.path().join(".claude")).unwrap();
        let off = json!({"deniedMcpServers": [{"serverName": "git"}, {"serverName": "a b"},
            {"serverUrl": "https://maps.example"}, 1]});
        let file = home.path().join(".claude/settings.json");
        std::fs::write(file, off.to_string()).unwrap();
        let all = servers(&env(home.path())).unwrap();
        let is_on: Vec<_> = all.iter().map(|one| (&*one.name, one.is_on)).collect();
        assert_eq!(is_on, [("a b", false), ("git", false), ("maps", true)]);
    }

    #[test]
    fn a_rule_is_about_the_servers_it_names() {
        for rule in [
            "mcp__my_db",
            "mcp__my_db__read",
            "mcp__my_db__*",
            "mcp__my_db*",
            "mcp__my_db(x)",
            "mcp__my_db__.*",
            "Edit|mcp__my_db__write",
            "mcp__(other|my_db)__.*",
        ] {
            assert!(is_about(rule, "my_db"), "{rule}");
        }
        for rule in [
            "Bash(my_db)",
            "mcp__my",
            "mcp__my_db2__read",
            "mcp__a_my_db",
        ] {
            assert!(!is_about(rule, "my_db"), "{rule}");
        }
        assert!(!is_about("mcp__my_db__read", "my"));
    }

    #[cfg(unix)]
    #[test]
    fn a_key_is_never_on_its_command_line() {
        let home = tempfile::tempdir().unwrap();
        let binary = home.path().join("claude");
        let says = "#!/bin/sh\nprintf '%s\\n' \"$@\" >> \"$HOME/args\"\ncat > \"$HOME/in\"\n\
            [ -z \"$FAILS\" ] || { echo no room >&2; exit 1; }\n";
        loft_config::write_program(&binary, says).unwrap();
        let mut env = env(home.path());
        env.insert("PATH".into(), "/usr/bin:/bin".into());
        let entry = json!({"command": "npx", "args": ["x"], "env": {"TOKEN": "sk-1"}});
        let server = WORDS.read("-one", entry.as_object().unwrap());
        add(&binary, &env, &server).unwrap();
        let read = |name: &str| std::fs::read_to_string(home.path().join(name)).unwrap();
        assert_eq!(read("args"), "mcp\nadd-json\n--scope\nuser\n--\n-one\n-\n");
        let told: Value = serde_json::from_str(&read("in")).unwrap();
        assert_eq!(WORDS.read("-one", told.as_object().unwrap()), server);

        std::fs::remove_file(home.path().join("args")).unwrap();
        remove(&binary, &env, &server).unwrap();
        assert_eq!(read("args"), "mcp\nremove\n--scope\nuser\n--\n-one\n");
        env.insert("FAILS".into(), "1".into());
        let why = remove(&binary, &env, &server).unwrap_err().to_string();
        assert!(why.ends_with("no room"), "{why}");
    }
}
