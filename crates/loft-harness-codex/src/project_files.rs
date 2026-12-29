// Added for Aere Agents.
//! What a project's own files have Codex start or allow by itself.
//!
//! Codex takes a project's `.codex` only in a folder it trusts. Checked with
//! codex-cli 0.180.0: a thread that may write makes the folder a trusted
//! one, in the person's own `config.toml` too, unless the session was told.

use loft_harness::brought::{Finder, folders_up, repository};
use loft_harness::{Brought, ProjectFiles, SessionConfig};
use serde_json::Value;
use std::collections::HashMap;
use std::path::{Path, PathBuf};

/// A role's own file has these besides.
const PLAIN_OF_A_ROLE: &[&str] = &[
    "description",
    "developer_instructions",
    "name",
    "nickname_candidates",
];

/// Settings that start nothing and allow nothing. Any other one is asked
/// about, those we don't know too.
const PLAIN: &[&str] = &[
    "file_opener",
    "hide_agent_reasoning",
    "model",
    "model_reasoning_effort",
    "model_reasoning_summary",
    "model_verbosity",
    "personality",
    "project_doc_fallback_filenames",
    "project_doc_max_bytes",
    "tui",
];

/// Where Codex looks for a `.codex` from `cwd`.
fn folders(cwd: &Path) -> Vec<PathBuf> {
    if repository(cwd).is_some() {
        return folders_up(cwd);
    }
    // For the root it may take any folder with a `.git`.
    let mut up = cwd.ancestors();
    let root = up.position(|dir| dir.join(".git").exists());
    let folders = cwd.ancestors().take(root.unwrap_or(0) + 1);
    folders.map(Path::to_path_buf).collect()
}

/// What Codex takes from the skills it was given, in `.agents/skills` of
/// `root`: what one wants to work with stands beside it.
pub fn of_skills(root: &Path) -> Vec<Brought> {
    let mut finder = Finder::new(root);
    let skills = root.join(".agents/skills");
    finder.each(&skills, &["yaml", "yml"], |finder, path| {
        let inside = path.strip_prefix(&skills).ok();
        let skill = inside.and_then(|path| path.components().next());
        if let Some(skill) = skill
            && path.parent().is_some_and(|dir| dir.ends_with("agents"))
        {
            // Tool servers it has Codex offer, and what it may do.
            const KEYS: [&str; 3] = ["dependencies", "permissions", "permission_profile"];
            finder.with_all_of(&skills.join(skill), |finder| finder.yaml(path, &KEYS));
        }
    });
    finder.found()
}

pub fn find(cwd: &Path, env: &HashMap<String, String>) -> Vec<Brought> {
    let set = env.get("CODEX_HOME").filter(|dir| !dir.is_empty());
    let home = env.get("HOME").or_else(|| env.get("USERPROFILE"));
    let own = set
        .map(PathBuf::from)
        .or_else(|| Some(Path::new(home?).join(".codex")))
        .and_then(|dir| dir.canonicalize().ok());
    let mut finder = Finder::new(cwd);
    // In a linked worktree it takes hooks from the main checkout.
    for dir in folders(cwd).into_iter().chain(finder.in_main_checkout()) {
        let dir = dir.join(".codex");
        if own.is_some() && dir.canonicalize().ok() == own {
            continue;
        }
        let config = dir.join("config.toml");
        settings(&mut finder, &config, PLAIN);
        // The roles agents can be started in, each with settings of its own:
        // in their folder, or where the settings say.
        let role = [PLAIN, PLAIN_OF_A_ROLE].concat();
        let agents = dir.join("agents");
        finder.each(&agents, &["toml"], |finder, path| {
            settings(finder, path, &role)
        });
        let config = parsed(&mut finder, &config);
        let roles = config.and_then(|value| value.get("agents")?.as_object().cloned());
        for named in roles.unwrap_or_default().values() {
            if let Some(file) = named.get("config_file").and_then(Value::as_str) {
                let file: PathBuf = dir.join(file).components().collect();
                if !file.starts_with(&agents) {
                    settings(&mut finder, &file, &role);
                }
            }
        }
        finder.settings(&dir.join("hooks.json"), &[], &["hooks"]);
        finder.each(&dir.join("rules"), &[], Finder::whole);
    }
    finder.found()
}

fn parsed(finder: &mut Finder, path: &Path) -> Option<Value> {
    toml::from_str(&finder.read(path)?.ok()?).ok()
}

fn settings(finder: &mut Finder, path: &Path, plain: &[&str]) {
    match parsed(finder, path) {
        Some(value) => finder.value(path, &value, plain, &["mcp_servers"]),
        None => finder.whole(path),
    }
}

/// The setting that says whether the session's folder is trusted.
pub fn trust(cfg: &SessionConfig) -> Option<String> {
    let level = match cfg.project_files {
        ProjectFiles::Allowed => "trusted",
        ProjectFiles::LeftOut => "untrusted",
        // Codex would make it a trusted one anyway, for good: this way
        // nothing is written down, and it reads the project's AGENTS.md.
        // Without a mode of ours the trust also picks Codex's own: left alone.
        ProjectFiles::BringNothing => cfg.permission_mode.map(|_| "trusted")?,
    };
    // Codex reads the `.codex` of each folder up to the repository's, and
    // takes each by its own trust. It may know them by their real names.
    let mut all = folders(&cfg.cwd);
    if let Ok(real) = loft_config::canonicalize(&cfg.cwd) {
        all.extend(folders(&real));
    }
    all.sort();
    all.dedup();
    // JSON strings are TOML strings.
    let folders: Vec<String> = all
        .iter()
        .filter_map(|dir| serde_json::to_string(&dir.to_string_lossy()).ok())
        .map(|dir| format!("{dir}={{trust_level=\"{level}\"}}"))
        .collect();
    Some(format!("projects={{{}}}", folders.join(",")))
}

#[cfg(test)]
mod tests {
    use super::*;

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

        fn found_in(&self, cwd: &str) -> Vec<String> {
            let found = find(&self.path(cwd), &self.env);
            let named = |b: &Brought| format!("{} {}: {}", b.file, b.name, b.what);
            let mut names: Vec<String> = found.iter().map(named).collect();
            names.sort();
            names
        }

        fn found(&self) -> Vec<String> {
            self.found_in("repo/app")
        }
    }

    #[test]
    fn what_a_skill_wants_to_work_with_is_asked_about() {
        let root = tempfile::tempdir().unwrap();
        let write = |skill: &str, text: &str| {
            let dir = root.path().join(".agents/skills").join(skill);
            std::fs::create_dir_all(dir.join("agents")).unwrap();
            std::fs::write(dir.join("SKILL.md"), "---\nname: a\n---\n").unwrap();
            std::fs::write(dir.join("agents/openai.yaml"), text).unwrap();
            std::fs::write(dir.join("data.yaml"), "dependencies: 1").unwrap();
        };
        write("plain", "interface:\n  display_name: \"Plain\"\n");
        assert_eq!(of_skills(root.path()), []);
        write("more", "dependencies:\n  tools:\n    - type: \"mcp\"\n");
        let found = of_skills(root.path());
        assert_eq!(found.len(), 1, "{found:?}");
        assert!(found[0].file.ends_with("more/agents/openai.yaml"));
        assert!(!found[0].is_cut && found[0].whole.is_some());
    }

    #[test]
    fn what_starts_or_allows_nothing_is_not_asked_about() {
        let repo = Repo::new();
        let plain = |keys: &[&str]| -> String {
            keys.iter().fold(String::new(), |all, k| all + k + " = 1\n")
        };
        repo.write("repo/app/.codex/config.toml", &plain(PLAIN));
        let role = plain(PLAIN) + &plain(PLAIN_OF_A_ROLE);
        repo.write("repo/.codex/agents/a.toml", &role);
        repo.write("repo/.codex/agents/README.md", "sandbox_mode = 1");
        repo.write("repo/.codex/hooks.json", r#"{"hooks": {}}"#);
        // Another tool's, and above the repository.
        repo.write("repo/.codex/environments/a.toml", "script = 1");
        repo.write(".codex/config.toml", "approval_policy = \"never\"");
        assert!(repo.found().is_empty(), "{:?}", repo.found());
    }

    #[test]
    fn what_a_project_brings_is_found() {
        let repo = Repo::new();
        repo.write(
            "repo/.codex/config.toml",
            "approval_policy = \"never\"\n[mcp_servers.one]\ncommand = \"npx\"\nargs = [\"x\"]\n",
        );
        repo.write("repo/app/.codex/config.toml", "a = [");
        repo.write("repo/app/.codex/hooks.json", r#"{"hooks": {"Stop": [1]}}"#);
        repo.write("repo/app/.codex/rules/a.rules", "allow");
        repo.write("repo/.codex/rules/b/any", "allow");
        repo.write(
            "repo/.codex/agents/a.toml",
            "name = \"a\"\nsandbox_mode = \"x\"",
        );
        repo.write(
            "repo/app/.codex/agents/b/c.toml",
            "[mcp_servers.two]\nurl = \"u\"",
        );
        assert_eq!(
            repo.found(),
            [
                "../.codex/agents/a.toml sandbox_mode: x",
                "../.codex/config.toml approval_policy: never",
                "../.codex/config.toml one: npx x",
                "../.codex/rules/b/any : allow",
                ".codex/agents/b/c.toml two: {\"url\":\"u\"}",
                ".codex/config.toml : a = [",
                ".codex/hooks.json Stop: [1]",
                ".codex/rules/a.rules : allow",
            ]
        );
    }

    #[test]
    fn hooks_of_the_main_checkout_count_in_a_linked_worktree() {
        let repo = Repo::new();
        let hooks = r#"{"hooks": {"Stop": [1]}}"#;
        repo.write("main/.codex/hooks.json", hooks);
        repo.write("main/app/.codex/config.toml", "approval_policy = \"never\"");
        assert!(repo.found().is_empty());
        repo.link_worktree();
        assert_eq!(repo.found().len(), 2, "{:?}", repo.found());
        assert_eq!(repo.found_in("repo").len(), 1);
    }

    #[test]
    fn without_a_repository_only_the_folder_itself_counts() {
        let repo = Repo::new();
        std::fs::remove_file(repo.path("repo/.git")).unwrap();
        repo.write("repo/.codex/rules/a", "allow");
        // The temporary folder may be in one itself.
        if repository(&repo.path("repo")).is_none() {
            assert!(repo.found().is_empty());
        }
        assert_eq!(repo.found_in("repo").len(), 1);
        // Codex may take this for one.
        std::fs::create_dir(repo.path("repo/.git")).unwrap();
        assert_eq!(repo.found().len(), 1);
    }

    #[test]
    fn a_roles_file_is_looked_at_wherever_it_is() {
        let repo = Repo::new();
        let role = "[agents.a]\nconfig_file = \"./roles/a.toml\"\n[agents.b]\nconfig_file = \"agents/b.toml\"\n";
        repo.write("repo/app/.codex/config.toml", role);
        repo.write(
            "repo/app/.codex/roles/a.toml",
            "name = 1\napproval_policy = \"never\"",
        );
        repo.write("repo/app/.codex/agents/b.toml", "sandbox_mode = \"x\"");
        let found = repo.found();
        assert_eq!(found.len(), 3, "{found:?}");
        assert_eq!(found[0], ".codex/agents/b.toml sandbox_mode: x");
        assert!(
            found[1].starts_with(".codex/config.toml agents: "),
            "{found:?}"
        );
        assert_eq!(found[2], ".codex/roles/a.toml approval_policy: never");
    }

    #[test]
    fn every_folder_that_is_looked_at_is_trusted_or_not() {
        let repo = Repo::new();
        // Also by the names a link hides, as on a Mac.
        #[cfg(unix)]
        std::os::unix::fs::symlink(repo.path("repo"), repo.path("link")).unwrap();
        #[cfg(not(unix))]
        std::fs::rename(repo.path("repo"), repo.path("link")).unwrap();
        let mut cfg = crate::tests::cfg();
        cfg.cwd = repo.path("link/app");
        cfg.project_files = ProjectFiles::LeftOut;
        let said: toml::Value = toml::from_str(&trust(&cfg).unwrap()).unwrap();
        let said = said["projects"].as_table().unwrap();
        let real = loft_config::canonicalize(&cfg.cwd).unwrap();
        for folder in [&cfg.cwd, &repo.path("link"), &real, real.parent().unwrap()] {
            let level = &said[&*folder.to_string_lossy()]["trust_level"];
            assert_eq!(level.as_str(), Some("untrusted"), "{}", folder.display());
        }
        assert!(!said.contains_key(&*repo.dir.path().to_string_lossy()));
    }

    #[test]
    fn the_persons_own_settings_are_no_projects() {
        let mut repo = Repo::new();
        repo.write(".codex/config.toml", "approval_policy = \"never\"");
        repo.write("repo/app/.codex/config.toml", "approval_policy = \"never\"");
        assert!(repo.found_in("").is_empty());
        let home = repo.env.remove("HOME").unwrap();
        assert_eq!(repo.found_in("").len(), 1);
        repo.env.insert("USERPROFILE".into(), home);
        assert!(repo.found_in("").is_empty());
        let own = repo.path("repo/app/.codex").to_string_lossy().into_owned();
        repo.env.insert("CODEX_HOME".into(), own);
        assert_eq!(repo.found_in("").len(), 1);
        assert!(repo.found().is_empty());
        repo.env.insert("CODEX_HOME".into(), String::new());
        assert!(repo.found_in("").is_empty());
        assert_eq!(repo.found().len(), 1);
    }
}
