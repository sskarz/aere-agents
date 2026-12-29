// Added for Aere Agents.
//! What a project's own files have Claude Code start or allow by itself.
//! Checked with Claude Code 2.1.358: in its terminal it asks whether the
//! folder is trusted first, with `-p` it doesn't.

use loft_harness::Brought;
use loft_harness::brought::{Finder, folders_up};
use serde_json::json;
use std::collections::HashMap;
use std::path::{Path, PathBuf};

const SERVERS: &str = ".mcp.json";

/// Settings that start nothing and allow nothing. Any other one is asked
/// about, those we don't know too.
const PLAIN: &[&str] = &[
    "alwaysThinkingEnabled",
    "attribution",
    "cleanupPeriodDays",
    "companyAnnouncements",
    "disableAllHooks",
    "disabledMcpjsonServers",
    "effortLevel",
    // About the servers of `.mcp.json`, which are asked about themselves.
    "enableAllProjectMcpServers",
    "enabledMcpjsonServers",
    "includeCoAuthoredBy",
    "language",
    "model",
    "outputStyle",
    "prefersReducedMotion",
    "respectGitignore",
    "showTurnDuration",
    "spinnerTipsEnabled",
    "spinnerVerbs",
];

/// The person's own settings folder.
fn own_folder(env: &HashMap<String, String>) -> Option<PathBuf> {
    let set = env.get("CLAUDE_CONFIG_DIR").filter(|dir| !dir.is_empty());
    let home = || env.get("HOME").or_else(|| env.get("USERPROFILE"));
    set.map(PathBuf::from)
        .or_else(|| Some(Path::new(home()?).join(".claude")))
}

pub fn find(cwd: &Path, env: &HashMap<String, String>) -> Vec<Brought> {
    let own = own_folder(env).and_then(|dir| dir.canonicalize().ok());
    let is_own = |dir: &Path| own.is_some() && dir.canonicalize().ok() == own;
    let mut finder = Finder::new(cwd);
    // Claude reads this one in every folder above, too.
    for dir in cwd.ancestors() {
        finder.settings(&dir.join(SERVERS), &[], &["mcpServers"]);
    }
    let main = finder.in_main_checkout();
    let folders = folders_up(cwd);
    // The one that isn't committed it also takes from the repository's root
    // and from the main checkout of a linked worktree. For the root it takes
    // any folder with a `.git`, so all of them are looked at.
    let mut settings = vec![(cwd, "settings.json")];
    let local = folders.iter().chain(&main);
    settings.extend(local.map(|dir| (dir.as_path(), "settings.local.json")));
    for (dir, name) in settings {
        let dir = dir.join(".claude");
        if !is_own(&dir) {
            let path = dir.join(name);
            match finder.parsed(&path) {
                Some(mut value) => {
                    // A rule that asks or refuses allows nothing.
                    if let Some(rules) = value.pointer_mut("/permissions")
                        && let Some(rules) = rules.as_object_mut()
                    {
                        rules.retain(|key, _| !matches!(key.as_str(), "ask" | "deny"));
                    }
                    finder.value(&path, &value, PLAIN, &["hooks"]);
                }
                None => finder.whole(&path),
            }
        }
    }
    for dir in folders.iter().chain(&main) {
        let dir = dir.join(".claude");
        if !is_own(&dir) {
            words(&mut finder, &dir);
        }
    }
    finder.found()
}

/// What Claude Code takes from the `.claude` of a folder it was only given
/// (`--add-dir`): agents, commands and skills, and which plugins to use. No
/// hooks, servers or permissions, and nothing from the folders above.
pub fn of_a_folder(folder: &Path, env: &HashMap<String, String>) -> Vec<Brought> {
    let own = own_folder(env).and_then(|dir| dir.canonicalize().ok());
    let dir = folder.join(".claude");
    let mut finder = Finder::new(folder);
    if own.is_some() && dir.canonicalize().ok() == own {
        return Vec::new();
    }
    const PLUGINS: [&str; 2] = ["enabledPlugins", "extraKnownMarketplaces"];
    for name in ["settings.json", "settings.local.json"] {
        let path = dir.join(name);
        match finder.parsed(&path) {
            Some(mut value) => {
                if let Some(settings) = value.as_object_mut() {
                    settings.retain(|key, _| PLUGINS.contains(&key.as_str()));
                }
                finder.value(&path, &value, &[], &PLUGINS);
            }
            None => finder.whole(&path),
        }
    }
    words(&mut finder, &dir);
    finder.found()
}

/// The agents, commands and skills in a `.claude`.
fn words(finder: &mut Finder, dir: &Path) {
    // A folder of skills can be a plugin, with servers and hooks. Claude
    // takes it in a folder the person trusted in its terminal once.
    let skills = dir.join("skills");
    let in_plugin = |path: &Path| {
        let folders = path.ancestors().skip(1);
        let folders = folders.take_while(|dir| dir.starts_with(&skills));
        let mut manifests = folders.map(|dir| dir.join(".claude-plugin"));
        manifests.any(|dir| dir.symlink_metadata().is_ok())
    };
    let look = |finder: &mut Finder, path: &Path| {
        let json = path
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("json"));
        if json && in_plugin(path) {
            return finder.whole(path);
        } else if json && path.is_file() && !path.is_symlink() {
            // A skill's own data.
            return;
        }
        let keys = [
            "hooks",
            "mcpServers",
            "allowed-tools",
            "allowed_tools",
            "allowedTools",
            "permissionMode",
        ];
        finder.front_matter(path, &keys);
    };
    for kind in ["agents", "commands"] {
        finder.each(&dir.join(kind), &["md", "json"], look);
    }
    // Its hooks and tools are often programs in the skill's own folder.
    finder.each(&skills, &["md", "json"], |finder, path| {
        let skill = path.strip_prefix(&skills).ok();
        let skill = skill.and_then(|path| path.components().next());
        let skill = skill.map(|name| skills.join(name));
        match skill.filter(|skill| skill.is_dir()) {
            Some(skill) => finder.with_all_of(&skill, |finder| look(finder, path)),
            None => look(finder, path),
        }
    });
}

/// Whether all of it is servers that can be named: then the rest of the
/// project's files, its instructions among them, can still count.
fn only_servers(brought: &[Brought]) -> bool {
    let server = |b: &Brought| !b.name.is_empty() && b.file.ends_with(SERVERS);
    brought.iter().all(server)
}

/// The arguments that ask Claude Code for its commands without what [`find`]
/// finds. It starts no servers for that.
pub fn left_out_of_a_list(cwd: &Path, env: &HashMap<String, String>) -> &'static [&'static str] {
    match only_servers(&find(cwd, env)) {
        true => &[],
        false => &["--setting-sources", "user"],
    }
}

/// How Claude Code is started without what [`find`] finds.
#[derive(Debug, PartialEq, Eq)]
pub enum LeftOut {
    /// By these names, in its settings.
    Servers(Vec<String>),
    /// With none of the project's settings.
    All,
}

pub fn left_out(cwd: &Path, env: &HashMap<String, String>, args: &[String]) -> LeftOut {
    let brought = find(cwd, env);
    if only_servers(&brought) && !crate::has_own_settings(args) {
        return LeftOut::Servers(brought.into_iter().map(|b| b.name).collect());
    }
    LeftOut::All
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;

    /// A repository of its own, a folder in it and a home beside it.
    struct Repo {
        dir: tempfile::TempDir,
        env: HashMap<String, String>,
    }

    impl Repo {
        fn new() -> Self {
            let dir = tempfile::tempdir().unwrap();
            let home = dir.path().join("home").to_string_lossy().into_owned();
            let env = HashMap::from([("HOME".to_owned(), home)]);
            let repo = Self { dir, env };
            repo.write("repo/.git", "gitdir: x");
            repo.write("repo/app/README.md", "");
            repo.write("home/.claude/settings.json", "{}");
            repo
        }

        fn path(&self, path: &str) -> PathBuf {
            self.dir.path().join(path)
        }

        fn write(&self, path: &str, text: &str) {
            let path = self.path(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }

        /// Makes `repo` a linked worktree of `main`, beside it.
        fn link_worktree(&self) {
            let own = self.path("main/.git/worktrees/repo");
            self.write("main/.git/worktrees/repo/commondir", "../..\n");
            self.write("repo/.git", &format!("gitdir: {}\n", own.display()));
        }

        /// What is found, but for what stands above the repository: this
        /// computer's own files.
        fn found_in(&self, cwd: &str) -> Vec<String> {
            let found = find(&self.path(cwd), &self.env);
            let up = "../".repeat(cwd.split('/').count());
            let here = |b: &&Brought| !b.file.starts_with(&up) && !b.file.starts_with('/');
            let named = |b: &Brought| format!("{} {}: {}", b.file, b.name, b.what);
            let mut names: Vec<String> = found.iter().filter(here).map(named).collect();
            names.sort();
            names
        }

        fn found(&self) -> Vec<String> {
            self.found_in("repo/app")
        }

        fn left_out(&self, args: &[&str]) -> LeftOut {
            let args: Vec<String> = args.iter().map(|a| (*a).to_owned()).collect();
            left_out(&self.path("repo/app"), &self.env, &args)
        }
    }

    const USER: [&str; 2] = ["--setting-sources", "user"];
    const SERVER: &str = r#"{"mcpServers": {"one": {"command": "npx", "args": ["x"]}}}"#;

    #[test]
    fn what_starts_or_allows_nothing_is_not_asked_about() {
        let repo = Repo::new();
        let mut plain: serde_json::Map<String, Value> = PLAIN
            .iter()
            .map(|key| ((*key).to_owned(), json!(["x"])))
            .collect();
        plain.insert("$schema".into(), json!("x"));
        plain.insert("hooks".into(), json!({}));
        let rules = json!({"deny": ["Bash(rm:*)"], "ask": ["Bash"]});
        plain.insert("permissions".into(), rules);
        for name in ["settings.json", "settings.local.json"] {
            let file = format!("repo/app/.claude/{name}");
            repo.write(&file, &Value::Object(plain.clone()).to_string());
        }
        repo.write(
            "repo/app/.mcp.json",
            r#"{"$schema": "x", "mcpServers": {}}"#,
        );
        repo.write("repo/.claude/skills/a/SKILL.md", "---\nname: a\n---\nText");
        repo.write("repo/.claude/skills/a/data.json", SERVER);
        // The repository is a plugin itself: not one that starts by itself.
        repo.write("repo/.claude-plugin/plugin.json", SERVER);
        assert!(repo.found().is_empty(), "{:?}", repo.found());
    }

    #[test]
    fn each_file_that_brings_something_is_found() {
        let front = "---\nname: a\nKEY: x\n---\n";
        let skill = |key: &str| front.replace("KEY", key);
        let (allow, hook) = (r#"{"permissions": {"allow": ["Bash"]}}"#, r#"{"x": 1}"#);
        let mut files = vec![
            ("repo/app/.mcp.json", SERVER.to_owned()),
            ("repo/.mcp.json", SERVER.to_owned()),
            ("repo/app/.claude/settings.json", allow.to_owned()),
            ("repo/app/.claude/settings.local.json", allow.to_owned()),
            ("repo/app/.claude/settings.json", hook.to_owned()),
            ("repo/app/.claude/settings.json", "{not json".to_owned()),
            ("repo/app/.claude/agents/a.md", skill("hooks")),
            ("repo/app/.claude/commands/b/a.md", skill("hooks")),
            (
                "repo/app/.claude/commands/node_modules/a.md",
                skill("hooks"),
            ),
            ("repo/.claude/agents/a.md", skill("hooks")),
            ("repo/.claude/commands/a.md", skill("hooks")),
            ("repo/.claude/skills/a/SKILL.md", skill("hooks")),
            (
                "repo/.claude/skills/a/.claude-plugin/plugin.json",
                hook.to_owned(),
            ),
        ];
        let keys = [
            "mcpServers",
            "allowed-tools",
            "allowed_tools",
            "allowedTools",
            "permissionMode",
        ];
        files.extend(keys.map(|key| ("repo/app/.claude/skills/a/SKILL.md", skill(key))));
        for (file, text) in files {
            let repo = Repo::new();
            repo.write(file, &text);
            let found = repo.found();
            let name = Path::new(file).file_name().unwrap().to_str().unwrap();
            assert_eq!(found.len(), 1, "{file} {text}");
            assert!(found[0].contains(name), "{found:?}");
        }
    }

    #[test]
    fn of_a_given_folder_only_what_claude_takes_from_there_counts() {
        let repo = Repo::new();
        let found = |folder: &str| {
            let named = |b: Brought| format!("{} {}: {}", b.file, b.name, b.what);
            let found = of_a_folder(&repo.path(folder), &repo.env);
            found.into_iter().map(named).collect::<Vec<_>>()
        };
        // Above it, and what is a project's alone.
        repo.write("repo/.claude/skills/a/SKILL.md", AGENT);
        repo.write("repo/app/.mcp.json", SERVER);
        let hooks = r#"{"hooks": {"Stop": [1]}, "permissions": {"allow": ["Bash"]}}"#;
        repo.write("repo/app/.claude/settings.json", hooks);
        assert!(found("repo/app").is_empty(), "{:?}", found("repo/app"));

        repo.write(
            "repo/app/.claude/settings.local.json",
            r#"{"hooks": {"Stop": [1]}, "enabledPlugins": {"p@m": true}}"#,
        );
        repo.write("repo/app/.claude/settings.json", "{not json");
        repo.write("repo/app/.claude/agents/a.md", AGENT);
        repo.write("repo/app/.claude/commands/b.md", AGENT);
        repo.write("repo/app/.claude/skills/c/SKILL.md", AGENT);
        repo.write("repo/app/.claude/skills/d/.claude-plugin/plugin.json", "{}");
        assert_eq!(
            found("repo/app"),
            [
                ".claude/settings.json : {not json",
                ".claude/settings.local.json p@m: true",
                ".claude/agents/a.md : hooks: 1",
                ".claude/commands/b.md : hooks: 1",
                ".claude/skills/c/SKILL.md : hooks: 1",
                ".claude/skills/d/.claude-plugin/plugin.json : {}",
            ]
        );
        // The person's own home, given as a folder.
        repo.write("home/.claude/agents/a.md", AGENT);
        assert!(found("home").is_empty());
    }

    #[test]
    fn only_servers_are_left_out_by_name() {
        let repo = Repo::new();
        repo.write("repo/.mcp.json", SERVER);
        assert_eq!(repo.found(), ["../.mcp.json one: npx x"]);
        let LeftOut::Servers(off) = repo.left_out(&[]) else {
            panic!("all of it is")
        };
        assert!(off.contains(&"one".to_owned()));
        assert_eq!(repo.left_out(&["--settings=x"]), LeftOut::All);
        let list = || left_out_of_a_list(&repo.path("repo/app"), &repo.env);
        assert!(list().is_empty());

        // Named or not: a file that isn't understood is left out whole.
        repo.write("repo/.mcp.json", "{not json");
        assert_eq!(repo.left_out(&[]), LeftOut::All);
        repo.write("repo/.mcp.json", SERVER);
        repo.write(
            "repo/app/.claude/settings.local.json",
            r#"{"hooks": {"Stop": [1]}, "permissions": {"allow": ["Bash"], "deny": ["x"]}}"#,
        );
        assert_eq!(
            repo.found(),
            [
                "../.mcp.json one: npx x",
                ".claude/settings.local.json Stop: [1]",
                r#".claude/settings.local.json permissions: {"allow":["Bash"]}"#,
            ]
        );
        assert_eq!(repo.left_out(&[]), LeftOut::All);
        assert_eq!(list(), USER);
    }

    #[test]
    fn servers_above_the_repository_count_too() {
        let repo = Repo::new();
        let above = || find(&repo.path("repo/app"), &repo.env).len();
        let before = above();
        repo.write(".mcp.json", SERVER);
        assert_eq!(above(), before + 1);
        // The rest of what is there doesn't.
        repo.write(".claude/agents/a.md", "---\nhooks: 1\n---\n");
        assert_eq!(above(), before + 1);
    }

    const HOOK: &str = r#"{"hooks": {"Stop": [1]}}"#;
    const AGENT: &str = "---\nhooks: 1\n---\n";

    #[test]
    fn local_settings_of_the_repositorys_root_count_in_its_folders() {
        let repo = Repo::new();
        repo.write("repo/.claude/settings.json", HOOK);
        assert!(repo.found().is_empty());
        repo.write("repo/.mcp.json", SERVER);
        repo.write("repo/.claude/settings.local.json", HOOK);
        assert_eq!(
            repo.found(),
            [
                "../.claude/settings.local.json Stop: [1]",
                "../.mcp.json one: npx x"
            ]
        );
        assert_eq!(repo.left_out(&[]), LeftOut::All);
        // So do those of any folder with a `.git`, for Claude.
        repo.write("repo/app/in/README.md", "");
        std::fs::create_dir(repo.path("repo/app/.git")).unwrap();
        repo.write("repo/app/.claude/settings.local.json", HOOK);
        let found = repo.found_in("repo/app/in");
        assert_eq!(found.len(), 3, "{found:?}");
        // From the root itself, once.
        let from_root = [
            ".claude/settings.json Stop: [1]",
            ".claude/settings.local.json Stop: [1]",
            ".mcp.json one: npx x",
        ];
        assert_eq!(repo.found_in("repo"), from_root);
    }

    #[test]
    fn settings_of_the_main_checkout_count_in_a_linked_worktree() {
        let repo = Repo::new();
        let count = |cwd: &str| find(&repo.path(cwd), &repo.env).len();
        let before = (count("repo"), count("repo/app"));
        repo.write("main/.claude/settings.local.json", HOOK);
        repo.write("main/.claude/agents/a.md", AGENT);
        repo.write("main/.claude/skills/a/SKILL.md", AGENT);
        assert_eq!((count("repo"), count("repo/app")), before);
        repo.link_worktree();
        let now = (count("repo"), count("repo/app"));
        assert_eq!(now, (before.0 + 3, before.1 + 3));
        assert_eq!(repo.left_out(&[]), LeftOut::All);
        // Not its other settings, nor the person's own.
        repo.write("main/.claude/settings.json", HOOK);
        assert_eq!(count("repo"), now.0);
        let mut env = repo.env.clone();
        let own = repo.path("main/.claude").to_string_lossy().into_owned();
        env.insert("CLAUDE_CONFIG_DIR".into(), own);
        assert_eq!(find(&repo.path("repo"), &env).len(), before.0);
    }

    #[test]
    fn all_folders_count_without_a_repository() {
        let repo = Repo::new();
        std::fs::remove_file(repo.path("repo/.git")).unwrap();
        let count = || find(&repo.path("repo/app"), &repo.env).len();
        let before = count();
        repo.write(".claude/agents/a.md", AGENT);
        repo.write("repo/.claude/commands/a.md", AGENT);
        repo.write("repo/.claude/settings.local.json", HOOK);
        assert_eq!(count(), before + 3);
    }

    #[cfg(unix)]
    #[test]
    fn a_plugin_is_found_by_whatever_names_it_has() {
        use std::os::unix::fs::symlink;
        let repo = Repo::new();
        let skills = "repo/app/.claude/skills";
        repo.write(&format!("{skills}/p/.claude-plugin/plugin.json"), "{}");
        repo.write(&format!("{skills}/p/hooks/hooks.json"), "{}");
        repo.write(&format!("{skills}/a/SKILL.md"), "Text");
        let link = |to: &str, name: &str| symlink(to, repo.path(&format!("{skills}/{name}")));
        link("../p/.claude-plugin", "a/b").unwrap();
        link("../p/hooks", "a/c").unwrap();
        assert_eq!(
            repo.found(),
            [
                ".claude/skills/p/.claude-plugin/plugin.json : {}",
                ".claude/skills/p/hooks/hooks.json : {}",
            ]
        );
        // The folder of skills, under the name of one in it.
        let repo = Repo::new();
        repo.write(&format!("{skills}/.claude-plugin/plugin.json"), "{}");
        repo.write(&format!("{skills}/hooks/hooks.json"), "{}");
        symlink(".", repo.path(&format!("{skills}/x"))).unwrap();
        assert_eq!(repo.found().len(), 2, "{:?}", repo.found());
    }

    #[test]
    fn a_skill_folder_that_is_a_plugin_is_brought() {
        let repo = Repo::new();
        let plugin = "repo/app/.claude/skills/p";
        repo.write(
            &format!("{plugin}/.claude-plugin/plugin.json"),
            r#"{"name": "p"}"#,
        );
        repo.write(&format!("{plugin}/hooks/hooks.JSON"), "{\"hooks\": 1}");
        repo.write(&format!("{plugin}/.mcp.json"), SERVER);
        assert_eq!(
            repo.found(),
            [
                r#".claude/skills/p/.claude-plugin/plugin.json : {"name": "p"}"#.to_owned(),
                format!(".claude/skills/p/.mcp.json : {SERVER}"),
                ".claude/skills/p/hooks/hooks.JSON : {\"hooks\": 1}".to_owned(),
            ]
        );
        assert_eq!(repo.left_out(&[]), LeftOut::All);
    }

    #[test]
    fn the_persons_own_settings_are_no_projects() {
        let mut repo = Repo::new();
        let hooks = r#"{"hooks": {"Stop": [1]}}"#;
        repo.write("home/.claude/settings.json", hooks);
        repo.write("home/.claude/agents/a.md", "---\nhooks: 1\n---\n");
        assert!(repo.found_in("home").is_empty());
        let home = repo.env.remove("HOME").unwrap();
        assert_eq!(repo.found_in("home").len(), 2);
        repo.env.insert("USERPROFILE".into(), home.clone());
        assert!(repo.found_in("home").is_empty());
        // Somewhere else, they are.
        let own = repo.path("repo/app/.claude").to_string_lossy().into_owned();
        repo.env.insert("CLAUDE_CONFIG_DIR".into(), own);
        assert_eq!(repo.found_in("home").len(), 2);
        repo.write("repo/app/.claude/settings.json", hooks);
        assert!(repo.found().is_empty());
        repo.env.insert("CLAUDE_CONFIG_DIR".into(), String::new());
        assert!(repo.found_in("home").is_empty());
        assert_eq!(repo.found().len(), 1);
    }
}
