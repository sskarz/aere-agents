// Added for Aere Agents.
//! What a project's own files have an ACP agent start or allow by itself.

use loft_harness::Brought;
use loft_harness::brought::{Finder, folders_up};
use loft_protocol::HarnessId;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::path::Path;

/// Starts OpenCode without most of the project's settings (checked with
/// OpenCode 1.19.6; [`OPENCODE_STAYS`]).
pub const OPENCODE_WITHOUT: (&str, &str) = ("OPENCODE_DISABLE_PROJECT_CONFIG", "1");

/// What OpenCode loads all the same with a session's first prompt, or may.
const OPENCODE_STAYS: &[&str] = &[
    "",
    "enterprise",
    "experimental",
    "formatter",
    "lsp",
    "plugin",
    "plugins",
    "provider",
    "providers",
    "reference",
    "references",
    "shell",
    "skills",
];

/// OpenCode's settings that start nothing and allow nothing. Any other one
/// is asked about, those we don't know too.
const OPENCODE_PLAIN: &[&str] = &[
    "autoupdate",
    "command",
    "compaction",
    "default_agent",
    "disabled_providers",
    "enabled_providers",
    "instructions",
    "keybinds",
    "model",
    "small_model",
    "snapshot",
    "theme",
    "tui",
    "username",
];

pub fn find(agent: &str, cwd: &Path, env: &HashMap<String, String>) -> Vec<Brought> {
    let home = env.get("HOME").or_else(|| env.get("USERPROFILE"));
    let home = home.and_then(|home| Path::new(home).canonicalize().ok());
    // In the home folder these are the person's own.
    let is_home = |dir: &Path| home.is_some() && dir.canonicalize().ok() == home;
    let mut finder = Finder::new(cwd);
    let mut folders = folders_up(cwd);
    if [HarnessId::KIRO, HarnessId::ANTIGRAVITY].contains(&agent) {
        // Not tried. The other two take nothing from there.
        folders.extend(finder.in_main_checkout());
    }
    for dir in folders.iter().filter(|dir| !is_home(dir)) {
        match agent {
            HarnessId::OPENCODE => opencode(&mut finder, dir),
            HarnessId::KIRO => kiro(&mut finder, dir),
            HarnessId::ANTIGRAVITY => antigravity(&mut finder, dir),
            HarnessId::COPILOT => copilot(&mut finder, dir),
            _ => debug_assert!(false, "what does {agent} take from a project?"),
        }
    }
    match agent {
        HarnessId::OPENCODE => finder.found_when_filled_in(),
        _ => finder.found(),
    }
}

/// Whether `agent` can be started without `brought`.
pub fn leaves_out(agent: &str, brought: &[Brought]) -> bool {
    let goes = |b: &Brought| {
        // Only what stands in a folder the agent looks in, not what is
        // called the same further down.
        let mut file = b.file.as_str();
        while let Some(rest) = file.strip_prefix("../") {
            file = rest;
        }
        let own = file.strip_prefix(".opencode/");
        match (own.unwrap_or(file), own.is_some()) {
            ("opencode.json" | "opencode.jsonc", _) => !OPENCODE_STAYS.contains(&b.name.as_str()),
            ("package.json", true) => true,
            (file, own) => own && (file.starts_with("tool/") || file.starts_with("tools/")),
        }
    };
    match agent {
        HarnessId::OPENCODE => brought.iter().all(goes),
        _ => brought.is_empty(),
    }
}

fn opencode(finder: &mut Finder, dir: &Path) {
    let own = dir.join(".opencode");
    for dir in [dir, &own] {
        for name in ["opencode.json", "opencode.jsonc"] {
            let path = dir.join(name);
            match finder.parsed_when_filled_in(&path) {
                Some(mut value) => {
                    if let Some(settings) = value.as_object_mut() {
                        settings.retain(|key, value| !refuses(key, value));
                    }
                    finder.value(&path, &value, OPENCODE_PLAIN, &["mcp"]);
                }
                None => finder.whole(&path),
            }
        }
    }
    // OpenCode writes one itself, for its own package.
    let packages = own.join("package.json");
    let written = json!({ "dependencies": { "@opencode-ai/plugin": "" } });
    let found = finder.parsed(&packages);
    let is_its_own = found.is_some_and(|mut found| {
        if let Some(version) = found.pointer_mut("/dependencies/@opencode-ai~1plugin")
            && is_version(version)
        {
            *version = "".into();
        }
        found == written
    });
    if !is_its_own {
        finder.whole(&packages);
    }
    for kind in ["plugin", "plugins", "tool", "tools"] {
        finder.each(&own.join(kind), &[], Finder::program);
    }
    for kind in ["agent", "agents", "mode", "modes"] {
        finder.each(&own.join(kind), &["md"], |finder, path| {
            finder.front_matter(path, &["permission", "tools"]);
        });
    }
    // Text it gives the model, but the front matter can be more than that.
    for kind in ["command", "commands", "skill", "skills"] {
        texts(finder, &own.join(kind));
    }
    for other in [".claude/skills", ".agents/skills"] {
        texts(finder, &dir.join(other));
    }
}

/// Markdown files that say nothing we know of about what may run.
fn texts(finder: &mut Finder, dir: &Path) {
    finder.each(dir, &["md"], |finder, path| finder.front_matter(path, &[]));
}

/// Whether a setting of OpenCode's only says no, or to ask.
fn refuses(key: &str, value: &Value) -> bool {
    let all =
        |words: &[&str]| all_leaves(value, &|v| v.as_str().is_some_and(|v| words.contains(&v)));
    match key {
        "permission" => all(&["ask", "deny"]),
        "share" => all(&["manual", "disabled"]),
        "tools" => all_leaves(value, &|v| *v == Value::Bool(false)),
        _ => false,
    }
}

fn all_leaves(value: &Value, fits: &dyn Fn(&Value) -> bool) -> bool {
    match value {
        Value::Object(fields) => fields.values().all(|value| all_leaves(value, fits)),
        other => fits(other),
    }
}

/// A plain version, not an address the package is taken from.
fn is_version(version: &Value) -> bool {
    let plain = |c: char| c.is_ascii_alphanumeric() || ".-^~".contains(c);
    version.as_str().is_some_and(|v| v.chars().all(plain))
}

// The next two from the agents' own pages (kiro.dev/docs/configuration,
// antigravity.google/docs), not tried. Neither names a way to start without.

fn kiro(finder: &mut Finder, dir: &Path) {
    let own = dir.join(".kiro");
    let servers = own.join("settings/mcp.json");
    finder.settings(&servers, &[], &["mcpServers"]);
    for kind in ["settings", "agents", "hooks", "workflows"] {
        finder.each(&own.join(kind), &[], |finder, path| {
            if path != servers {
                finder.whole(path);
            }
        });
    }
    for kind in ["skills", "steering"] {
        texts(finder, &own.join(kind));
    }
}

fn antigravity(finder: &mut Finder, dir: &Path) {
    for own in [".agents", ".agent", "_agents"] {
        let own = dir.join(own);
        finder.settings(&own.join("mcp_config.json"), &[], &["mcpServers"]);
        finder.settings(&own.join("hooks.json"), &[], &["hooks"]);
        finder.each(&own.join("plugins"), &["json"], Finder::whole);
        texts(finder, &own);
    }
}

/// GitHub Copilot's settings that start nothing and allow nothing.
const COPILOT_PLAIN: &[&str] = &["companyAnnouncements", "disableAllHooks", "model"];

/// Tried with Copilot 1.0.129. It runs the hooks of any folder with the
/// first prompt, and an agent's servers when that agent is used. In a folder
/// the person trusted in its terminal once, or when it may do all, the
/// servers and settings count too. It can't be told to leave them out.
fn copilot(finder: &mut Finder, dir: &Path) {
    let own = dir.join(".github");
    for servers in [dir.join(".mcp.json"), own.join("mcp.json")] {
        finder.settings(&servers, &[], &["mcpServers"]);
    }
    for folder in [own.join("copilot"), dir.join(".claude")] {
        for name in ["settings.json", "settings.local.json"] {
            finder.settings(&folder.join(name), COPILOT_PLAIN, &["hooks"]);
        }
    }
    finder.whole(&own.join("lsp.json"));
    for kind in ["hooks", "lsp"] {
        finder.each(&own.join(kind), &[], Finder::whole);
    }
    finder.each(&own.join("extensions"), &[], Finder::program);
    for folder in [".github", ".claude", ".agents", ".copilot"] {
        for kind in ["agents", "commands", "prompts", "skills"] {
            finder.each(&dir.join(folder).join(kind), &["md"], |finder, path| {
                let keys = ["mcp-servers", "hooks", "allowed-tools", "permissionMode"];
                finder.front_matter(path, &keys);
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    const ALL: [&str; 3] = [HarnessId::OPENCODE, HarnessId::KIRO, HarnessId::ANTIGRAVITY];
    const SERVER: &str =
        r#"{"$schema": "x", "mcpServers": {"one": {"command": "npx", "args": ["x"]}}}"#;

    /// A repository with a folder `app` in it, in a home folder.
    struct Repo {
        dir: tempfile::TempDir,
        env: HashMap<String, String>,
    }

    impl Repo {
        fn new() -> Self {
            let dir = tempfile::tempdir().unwrap();
            let home = dir.path().to_string_lossy().into_owned();
            let env = HashMap::from([("HOME".to_owned(), home)]);
            let repo = Self { dir, env };
            repo.write("repo/.git", "gitdir: x");
            repo.write("repo/app/README.md", "");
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

        fn found_in(&self, agent: &str, cwd: &str) -> Vec<String> {
            let found = find(agent, &self.path(cwd), &self.env);
            let named = |b: &Brought| format!("{} {}: {}", b.file, b.name, b.what);
            let mut names: Vec<String> = found.iter().map(named).collect();
            names.sort();
            names
        }

        fn found(&self, agent: &str) -> Vec<String> {
            self.found_in(agent, "repo/app")
        }

        fn leaves_out(&self, agent: &str) -> bool {
            let brought = find(agent, &self.path("repo/app"), &self.env);
            assert!(!brought.is_empty());
            leaves_out(agent, &brought)
        }
    }

    fn package(version: &str) -> String {
        format!(r#"{{"dependencies": {{"@opencode-ai/plugin": "{version}"}}}}"#)
    }

    #[test]
    fn what_starts_or_allows_nothing_is_not_asked_about() {
        let repo = Repo::new();
        let plain = OPENCODE_PLAIN
            .iter()
            .map(|key| ((*key).to_owned(), json!("x")));
        let plain = Value::Object(plain.collect()).to_string();
        for file in ["opencode.json", "opencode.jsonc", ".opencode/opencode.json"] {
            repo.write(&format!("repo/app/{file}"), &format!("{plain} // mine"));
        }
        repo.write("repo/app/.agents/skills/a/SKILL.md", "Text");
        repo.write("repo/app/.kiro/steering/a.md", "Text");
        repo.write(
            "repo/app/.opencode/agent/a.md",
            "---\nmodel: x\ntools:\n  write: false\npermission:\n  bash:\n    \"*\": ask\n---\n",
        );
        repo.write("repo/app/.opencode/command/a.md", "---\ntools: x\n---\n");
        repo.write(
            "repo/opencode.json",
            r#"{"share": "manual", "permission": {"bash": {"*": "ask"}, "edit": "deny"}, "tools": {"a": false}}"#,
        );
        for version in ["1.19.6", "^1.19.6-beta.1"] {
            repo.write("repo/app/.opencode/package.json", &package(version));
            for agent in ALL {
                assert!(repo.found(agent).is_empty(), "{:?}", repo.found(agent));
            }
        }
    }

    #[test]
    fn each_file_that_brings_something_is_found_by_its_agent() {
        let (open, kiro, anti) = (ALL[0], ALL[1], ALL[2]);
        let servers = r#"{"mcp": {"one": {"command": ["npx", "x"]}},}"#;
        let (allow, tools) = ("---\npermission: allow\n---\n", "---\ntools: x\n---\n");
        let other = "---json\n{}\n---\n";
        let packages = package("https://x");
        for (agent, file, text) in [
            (open, "opencode.json", servers),
            (open, "opencode.jsonc", servers),
            (open, "opencode.json", "{not json"),
            (open, "opencode.json", r#"{"unknown": 1}"#),
            (open, "opencode.json", r#"{"model": "{env:x"}"#),
            (open, ".opencode/opencode.json", servers),
            (open, ".opencode/opencode.jsonc", servers),
            (open, ".opencode/package.json", &packages),
            (open, ".opencode/plugin/a.js", "run()"),
            (open, ".opencode/plugins/b/a.ts", "run()"),
            (open, ".opencode/tool/a.any", "run()"),
            (open, ".opencode/tools/a.ts", "run()"),
            (open, ".opencode/agent/a.md", allow),
            (open, ".opencode/agents/b/a.md", tools),
            (open, ".opencode/mode/a.md", allow),
            (open, ".opencode/modes/a.md", tools),
            (open, "opencode.json", r#"{"share": "auto"}"#),
            (
                open,
                "opencode.json",
                r#"{"tools": {"a": false, "b": true}}"#,
            ),
            (
                open,
                "opencode.json",
                r#"{"permission": {"a": "ask", "b": {"c": "allow"}}}"#,
            ),
            (open, ".opencode/command/a.md", other),
            (open, ".opencode/commands/a.md", other),
            (open, ".opencode/skill/a/SKILL.md", other),
            (open, ".opencode/skills/a/SKILL.md", other),
            (open, ".claude/skills/a/SKILL.md", other),
            (kiro, ".kiro/skills/a/SKILL.md", other),
            (kiro, ".kiro/steering/a.md", other),
            (anti, "_agents/rules/a.md", other),
            (kiro, ".kiro/settings/mcp.json", SERVER),
            (kiro, ".kiro/settings/other.json", SERVER),
            (kiro, ".kiro/agents/a.json", "{}"),
            (kiro, ".kiro/hooks/a.any", "{}"),
            (kiro, ".kiro/workflows/a.json", "{}"),
            (anti, ".agents/mcp_config.json", SERVER),
            (anti, ".agent/mcp_config.json", SERVER),
            (anti, "_agents/mcp_config.json", SERVER),
            (anti, ".agents/hooks.json", r#"{"hooks": {"Stop": [1]}}"#),
            (anti, ".agents/plugins/a/plugin.json", "{}"),
        ] {
            for (folder, up) in [("repo/app", ""), ("repo", "../")] {
                let repo = Repo::new();
                repo.write(&format!("{folder}/{file}"), text);
                for other in ALL {
                    let found = repo.found(other);
                    assert_eq!(found.len(), usize::from(other == agent), "{file} {found:?}");
                }
                let named = format!("{up}{file} ");
                assert!(repo.found(agent)[0].starts_with(&named), "{file}");
            }
        }
    }

    #[test]
    fn without_a_repository_all_folders_above_count() {
        let repo = Repo::new();
        repo.write("above/repo/app/README.md", "");
        let files = [
            (HarnessId::OPENCODE, "opencode.json", r#"{"unknown": 1}"#),
            (HarnessId::COPILOT, ".github/hooks/a.json", "{}"),
        ];
        for (agent, file, text) in files {
            let count = || repo.found_in(agent, "above/repo/app").len();
            let before = count();
            repo.write(&format!("above/{file}"), text);
            assert_eq!(count(), before + 1, "{agent}");
            repo.write("above/repo/.git", "gitdir: x");
            assert_eq!(count(), 0, "{agent}");
            std::fs::remove_file(repo.path("above/repo/.git")).unwrap();
        }
    }

    #[test]
    fn the_main_checkout_counts_where_it_isnt_known_not_to() {
        let repo = Repo::new();
        repo.link_worktree();
        repo.write("main/opencode.json", r#"{"unknown": 1}"#);
        repo.write("main/.github/hooks/a.json", "{}");
        repo.write("main/.kiro/hooks/a.json", "{}");
        repo.write("main/.agents/plugins/a.json", "{}");
        for (agent, count) in [
            (HarnessId::OPENCODE, 0),
            (HarnessId::COPILOT, 0),
            (HarnessId::KIRO, 1),
            (HarnessId::ANTIGRAVITY, 1),
        ] {
            assert_eq!(repo.found(agent).len(), count, "{agent}");
        }
    }

    #[test]
    fn what_another_file_says_is_asked_about_each_time() {
        let repo = Repo::new();
        let kept = |command: &str| {
            let servers = json!({"mcp": {"one": {"command": [command]}}});
            repo.write("repo/opencode.json", &servers.to_string());
            let mut found = find(HarnessId::OPENCODE, &repo.path("repo/app"), &repo.env);
            assert_eq!(found.len(), 1);
            found.remove(0).whole.is_some()
        };
        assert!(kept("{env:HOME}/a"));
        assert!(!kept("{file:a}"));
        assert!(!kept("{fi{env:A}le:a}"));
    }

    #[test]
    fn what_copilot_takes_from_a_project_is_found() {
        let agent = HarnessId::COPILOT;
        let hooks = r#"{"hooks": {"SessionStart": [1]}}"#;
        let front = |key: &str| format!("---\nname: a\ntools: x\n{key}: x\n---\n");
        let (servers, tools) = (front("mcp-servers"), front("allowed-tools"));
        for (file, text) in [
            (".mcp.json", SERVER),
            (".github/mcp.json", SERVER),
            (".github/copilot/settings.json", hooks),
            (".github/copilot/settings.local.json", hooks),
            (".github/copilot/settings.json", r#"{"enabledPlugins": 1}"#),
            (".claude/settings.json", hooks),
            (".claude/settings.local.json", hooks),
            (".github/hooks/a.json", "{}"),
            (".github/hooks/b/a.sh", "run"),
            (".github/lsp.json", "{}"),
            (".github/lsp/a.json", "{}"),
            (".github/extensions/a/extension.mjs", "run()"),
            (".github/agents/a.agent.md", &servers),
            (".claude/agents/a.md", &servers),
            (".github/skills/a/SKILL.md", &tools),
            (".github/prompts/a.prompt.md", &tools),
            (".claude/skills/a/SKILL.md", &tools),
            (".claude/commands/a.md", &tools),
            (".agents/skills/a/SKILL.md", &tools),
            (".copilot/skills/a/SKILL.md", &tools),
        ] {
            for folder in ["repo/app", "repo"] {
                let repo = Repo::new();
                repo.write(&format!("{folder}/{file}"), text);
                let found = repo.found(agent);
                assert_eq!(found.len(), 1, "{file} {found:?}");
                assert!(!repo.leaves_out(agent), "{file}");
                // Without it, nothing.
                std::fs::remove_file(repo.path(&format!("{folder}/{file}"))).unwrap();
                repo.write(&format!("{folder}/.github/agents/a.agent.md"), &front("x"));
                repo.write(&format!("{folder}/.github/workflows/a.yml"), "on: push");
                repo.write(
                    &format!("{folder}/.claude/settings.json"),
                    r#"{"model": "x"}"#,
                );
                assert!(repo.found(agent).is_empty(), "{:?}", repo.found(agent));
            }
        }
    }

    #[test]
    fn opencode_starts_without_all_but_what_it_loads_anyway() {
        let agent = HarnessId::OPENCODE;
        let repo = Repo::new();
        let servers = r#"{"mcp": {"one": {"command": ["npx", "x"]}}, "permission": "allow"}"#;
        repo.write("repo/opencode.jsonc", servers);
        repo.write("repo/.opencode/tool/a.js", "run()");
        repo.write("repo/.opencode/package.json", "{}");
        assert!(repo.leaves_out(agent));
        for key in OPENCODE_STAYS {
            repo.write("repo/opencode.jsonc", &json!({*key: ["x"]}).to_string());
            assert!(!repo.leaves_out(agent), "{key}");
        }
        repo.write("repo/opencode.jsonc", "{plugin");
        assert!(!repo.leaves_out(agent));
        for folder in ["plugin", "plugins"] {
            let repo = Repo::new();
            repo.write(&format!("repo/.opencode/{folder}/a.js"), "run()");
            assert!(!repo.leaves_out(agent));
        }
        // Whatever else it is, is not known to stay out.
        for file in [
            ".opencode/agent/a.md",
            ".opencode/command/a.md",
            ".opencode/skills/a/SKILL.md",
            ".claude/skills/a/SKILL.md",
            ".agents/skills/a/SKILL.md",
            // Called like something that does stay out.
            ".claude/skills/.opencode/tool/SKILL.md",
            ".opencode/skills/.opencode/tools/a.md",
            ".opencode/plugin/.opencode/package.json",
        ] {
            let repo = Repo::new();
            repo.write(&format!("repo/{file}"), "---json\n{}\n---\n");
            assert!(!repo.leaves_out(agent), "{file}");
        }
        // The other two have no way to be told.
        repo.write("repo/.kiro/settings/mcp.json", SERVER);
        repo.write("repo/.agents/mcp_config.json", SERVER);
        assert!(!repo.leaves_out(HarnessId::KIRO));
        assert!(!repo.leaves_out(HarnessId::ANTIGRAVITY));
    }

    #[test]
    fn the_persons_own_settings_are_no_projects() {
        let mut repo = Repo::new();
        repo.write(".kiro/settings/mcp.json", SERVER);
        assert!(repo.found_in(HarnessId::KIRO, "").is_empty());
        let home = repo.env.remove("HOME").unwrap();
        assert_eq!(repo.found_in(HarnessId::KIRO, "").len(), 1);
        repo.env.insert("USERPROFILE".into(), home);
        assert!(repo.found_in(HarnessId::KIRO, "").is_empty());
    }
}
