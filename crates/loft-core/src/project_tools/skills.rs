// Added for Aere Agents.
//! Aere's skills, in each agent's own skills folder: the tools' words are
//! short because these say the rest.

use super::Core;
use aere_tools::skill::{OTHER_MACHINES, OTHER_MACHINES_TEXT, Skill};
use aere_tools::{Role, Seat};
use loft_protocol::{HarnessId, Thread};
use std::collections::HashMap;
use std::io::{ErrorKind, Read as _, Write as _};
use std::path::{Path, PathBuf};

/// Where an agent reads the person's skills, under their home folder. `None`:
/// nobody knows, or the person moved it.
fn folder(
    agent: &HarnessId,
    home: &Path,
    env: &HashMap<String, String>,
) -> Option<&'static [&'static str]> {
    let moves = match agent.as_str() {
        HarnessId::CLAUDE => "CLAUDE_CONFIG_DIR",
        HarnessId::COPILOT => "COPILOT_HOME",
        HarnessId::OPENCODE => "XDG_CONFIG_HOME",
        _ => "",
    };
    let to = env.get(moves).filter(|to| !to.is_empty());
    let folder: &[&str] = match agent.as_str() {
        HarnessId::CLAUDE => &[".claude", "skills"],
        HarnessId::CODEX => &[".agents", "skills"],
        HarnessId::ANTIGRAVITY => &[".gemini", "skills"],
        HarnessId::COPILOT => &[".copilot", "skills"],
        HarnessId::OPENCODE => &[".config", "opencode", "skills"],
        _ => return None,
    };
    let is_there = to.is_none_or(|to| Path::new(to) == home.join(folder[0]));
    is_there.then_some(folder)
}

/// What an agent in this seat is told to read.
fn of_seat(seat: Seat) -> impl Iterator<Item = Skill> {
    let its = move |skill: &Skill| match skill {
        Skill::Projects => seat.role != Role::Chat,
        Skill::Artifacts => true,
        Skill::Memory => seat.role == Role::Chat && seat.remembers,
    };
    Skill::ALL.into_iter().filter(its)
}

impl Core {
    /// Puts the skills that `me`'s agent is told to read where it finds them:
    /// before it starts, because it looks once. Gives those that aren't there.
    /// `env`: what it starts with.
    pub(crate) fn give_skills(&self, me: &Thread, env: &HashMap<String, String>) -> Vec<Skill> {
        if self.machines_line().is_some() {
            self.give_machines_skill(me, env);
        }
        let seat = self.seat(me);
        let home = self.opts().skills_home.as_deref();
        let place = home.and_then(|home| Some((folder(&me.harness, home, env)?, home)));
        let is_there = |skill: Skill| {
            let Some((folder, home)) = place else {
                return false;
            };
            let text = skill.text(cfg!(target_os = "macos"));
            let put = put(home, folder, skill.name(), &text, skill.guide());
            if let Err(err) = &put {
                tracing::warn!(agent = %me.harness, skill = skill.name(), %err, "a skill isn't there");
            }
            put.is_ok()
        };
        of_seat(seat).filter(|skill| !is_there(*skill)).collect()
    }

    /// Which other machines there are stands in what agents are told ([`Core::machines_line`]). Antigravity doesn't show its model
    /// that, only what skills there are.
    fn give_machines_skill(&self, me: &Thread, env: &HashMap<String, String>) {
        let needs_it = me.harness.as_str() == HarnessId::ANTIGRAVITY;
        let home = self.opts().skills_home.as_deref().filter(|_| needs_it);
        let place = home.and_then(|home| Some((home, folder(&me.harness, home, env)?)));
        if let Some((home, folder)) = place
            && let Err(err) = put(home, folder, OTHER_MACHINES, OTHER_MACHINES_TEXT, None)
        {
            tracing::warn!(agent = %me.harness, %err, "the skill about other machines isn't there");
        }
    }

    /// There is no such machine any more. One that the person changed stays.
    pub(crate) fn take_machines_skill(&self) {
        let Some(home) = self.opts().skills_home.as_deref() else {
            return;
        };
        let folder = home.join(".gemini/skills").join(OTHER_MACHINES);
        let file = folder.join("SKILL.md");
        let is_ours = std::fs::read(&file).is_ok_and(|it| it == OTHER_MACHINES_TEXT.as_bytes());
        if is_ours && std::fs::remove_file(&file).is_ok() {
            // (Only an empty one goes.)
            std::fs::remove_dir(&folder).ok();
        }
    }

    /// What an engine from before put there, for Codex too. One of the person's with that name stays, and one that they changed.
    pub(crate) fn take_earlier_machines_skill(&self) {
        /// The two texts it had.
        const PRINTS: [&str; 2] = [
            "55933baa5c0511c9fd4087771c9b7cea800ce105fbea7b8ffcf63c0d96fbb3fe",
            "0d8290731562e4ab73f4820ed5a2c7451ed2d89012a55b09f5b0c740f21604cd",
        ];
        const MOST: u64 = 16 * 1024;
        let Some(home) = self.opts().skills_home.as_deref() else {
            return;
        };
        let Ok(home) = std::fs::canonicalize(home) else {
            return;
        };
        for folder in [".agents", ".gemini"] {
            let folder = home.join(folder).join("skills/aere-ssh-to-other-machines");
            // (Nothing is taken out through a link.)
            if std::fs::canonicalize(&folder).ok().as_ref() != Some(&folder) {
                continue;
            }
            let file = folder.join("SKILL.md");
            let is_small = std::fs::symlink_metadata(&file)
                .is_ok_and(|file| file.is_file() && file.len() <= MOST);
            let is_ours = is_small
                && std::fs::read_to_string(&file).is_ok_and(|text| {
                    PRINTS.contains(&crate::project_context::print_of(&text).as_str())
                });
            if is_ours && std::fs::remove_file(&file).is_ok() {
                std::fs::remove_dir(&folder).ok();
            }
        }
    }

    /// The agents that have a skill of that name among the person's own.
    pub(crate) fn has_own_skill(&self, name: &str) -> Vec<HarnessId> {
        let home = self.opts().skills_home.as_deref();
        home.map_or_else(Vec::new, |home| having(name, home, &self.env()))
    }
}

/// The agents that have the skill `name` in their own folder.
fn having(name: &str, home: &Path, env: &HashMap<String, String>) -> Vec<HarnessId> {
    let has = |agent: &HarnessId| {
        let folder = folder(agent, home, env).into_iter().flatten();
        let its = folder.fold(home.to_owned(), |at, part| at.join(part));
        its != home && its.join(name).join("SKILL.md").is_file()
    };
    let all = [
        HarnessId::CLAUDE,
        HarnessId::CODEX,
        HarnessId::ANTIGRAVITY,
        HarnessId::OPENCODE,
        HarnessId::COPILOT,
    ];
    let all = all.map(|agent| HarnessId(agent.into())).into_iter();
    all.filter(has).collect()
}

/// Only where the person's own folders lead, and over nothing but an earlier
/// version of the same skill. `guide`: the name and the text of a file that
/// goes beside it.
fn put(
    home: &Path,
    folder: &[&str],
    name: &str,
    text: &str,
    guide: Option<(&str, &str)>,
) -> std::io::Result<()> {
    let home = std::fs::canonicalize(home)?;
    let mut at: PathBuf = home.clone();
    for part in folder.iter().chain([&name]) {
        at.push(part);
        match std::fs::create_dir(&at) {
            Err(err) if err.kind() != ErrorKind::AlreadyExists => return Err(err),
            _ => at = std::fs::canonicalize(&at)?,
        }
        if !at.starts_with(&home) {
            let why = format!("{} leads out of the home folder", at.display());
            return Err(std::io::Error::new(ErrorKind::PermissionDenied, why));
        }
    }
    // (First: the skill points to it.)
    if let Some((beside, text)) = guide {
        let mark = text.lines().next().unwrap_or(text);
        put_file(&at, beside, text, mark)?;
    }
    let mark = format!("---\nname: {name}\n");
    put_file(&at, "SKILL.md", text, &mark)
}

/// `mark`: what an earlier one of Aere's begins with.
fn put_file(at: &Path, name: &str, text: &str, mark: &str) -> std::io::Result<()> {
    let file = at.join(name);
    if let Some(there) = std::fs::symlink_metadata(&file).map_or_else(
        |err| (err.kind() != ErrorKind::NotFound).then_some(Err(err)),
        |there| Some(Ok(there)),
    ) {
        let mut old = Vec::new();
        if there?.is_file() {
            let most = 1_024 * 1_024;
            std::fs::File::open(&file)?
                .take(most)
                .read_to_end(&mut old)?;
        }
        if old == text.as_bytes() {
            return Ok(());
        }
        // Somebody else's isn't touched.
        if !old.starts_with(mark.as_bytes()) {
            return Err(ErrorKind::AlreadyExists.into());
        }
    }
    let mut new = tempfile::Builder::new();
    new.prefix(".aere-");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        new.permissions(std::fs::Permissions::from_mode(0o666));
    }
    let mut new = new.tempfile_in(at)?;
    new.write_all(text.as_bytes())?;
    new.persist(&file)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn who_has_a_skill_of_that_name_is_known() {
        let home = tempfile::tempdir().unwrap();
        for folder in [".claude/skills", ".agents/skills"] {
            let folder = home.path().join(folder).join("letters");
            std::fs::create_dir_all(&folder).unwrap();
            std::fs::write(folder.join("SKILL.md"), "Letters").unwrap();
        }
        let all = |name, env: &[(&str, &str)]| -> Vec<String> {
            let env = env.iter().map(|(k, v)| ((*k).into(), (*v).into()));
            let agents = having(name, home.path(), &env.collect());
            agents.into_iter().map(|agent| agent.0).collect()
        };
        assert_eq!(all("letters", &[]), ["claude", "codex"]);
        assert!(all("maths", &[]).is_empty());
        // Nobody knows where the person moved it.
        let moved = [("CLAUDE_CONFIG_DIR", "/elsewhere")];
        assert_eq!(all("letters", &moved), ["codex"]);
    }

    #[test]
    fn each_agent_has_its_folder() {
        let is_at = |agent: &str, env: &[(&str, &str)]| {
            let env = env.iter().map(|(k, v)| ((*k).into(), (*v).into()));
            folder(&HarnessId(agent.into()), Path::new("/me"), &env.collect())
                .map(|parts| parts.join("/"))
        };
        for (agent, at) in [
            ("claude", ".claude/skills"),
            ("codex", ".agents/skills"),
            ("antigravity", ".gemini/skills"),
            ("copilot", ".copilot/skills"),
            ("opencode", ".config/opencode/skills"),
        ] {
            assert_eq!(is_at(agent, &[]).as_deref(), Some(at));
        }
        assert_eq!(is_at("mine", &[]), None);
        // The person moved it.
        assert_eq!(is_at("claude", &[("CLAUDE_CONFIG_DIR", "/x")]), None);
        assert_eq!(is_at("opencode", &[("XDG_CONFIG_HOME", "/x")]), None);
        assert_eq!(is_at("copilot", &[("COPILOT_HOME", "/x")]), None);
        assert!(is_at("claude", &[("CLAUDE_CONFIG_DIR", "")]).is_some());
        // To where it is anyway.
        assert!(is_at("claude", &[("CLAUDE_CONFIG_DIR", "/me/.claude/")]).is_some());
        assert!(is_at("opencode", &[("XDG_CONFIG_HOME", "/me/.config")]).is_some());
        assert!(is_at("codex", &[("XDG_CONFIG_HOME", "/x")]).is_some());
    }

    const FOLDER: &[&str] = &[".config", "opencode", "skills"];
    const NEW: &str = "---\nname: a\n---\nNew.";

    #[test]
    fn a_skill_is_put_there_and_replaced() {
        let home = tempfile::tempdir().unwrap();
        let file = home.path().join(".config/opencode/skills/a/SKILL.md");
        put(home.path(), FOLDER, "a", "---\nname: a\n---\nOld.", None).unwrap();
        put(home.path(), FOLDER, "a", NEW, None).unwrap();
        put(home.path(), FOLDER, "a", NEW, None).unwrap();
        assert_eq!(std::fs::read_to_string(&file).unwrap(), NEW);
        let folder = file.parent().unwrap();
        assert_eq!(std::fs::read_dir(folder).unwrap().count(), 1);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            std::fs::write(folder.join("usual"), "").unwrap();
            let mode = |file: &Path| std::fs::metadata(file).unwrap().permissions().mode();
            assert_eq!(mode(&file), mode(&folder.join("usual")));
        }

        std::fs::write(&file, "---\nname: b\n---\nThe person's.").unwrap();
        put(home.path(), FOLDER, "a", NEW, None).unwrap_err();
        assert!(std::fs::read_to_string(&file).unwrap().contains("person"));
    }

    #[cfg(unix)]
    #[test]
    fn links_lead_nowhere_else() {
        use std::os::unix::fs::symlink;
        let home = tempfile::tempdir().unwrap();
        let out = tempfile::tempdir().unwrap();
        symlink(out.path(), home.path().join(".config")).unwrap();
        put(home.path(), FOLDER, "a", NEW, None).unwrap_err();
        assert_eq!(std::fs::read_dir(out.path()).unwrap().count(), 0);

        // The person keeps their settings elsewhere in it.
        std::fs::create_dir_all(home.path().join("dotfiles/a")).unwrap();
        symlink(home.path().join("dotfiles"), home.path().join("skills")).unwrap();
        put(home.path(), &["skills"], "a", NEW, None).unwrap();
        let there = home.path().join("dotfiles/a/SKILL.md");
        assert_eq!(std::fs::read_to_string(&there).unwrap(), NEW);

        let secret = out.path().join("secret");
        std::fs::write(&secret, "---\nname: a\n---\nNo.").unwrap();
        std::fs::remove_file(&there).unwrap();
        symlink(&secret, &there).unwrap();
        put(home.path(), &["skills"], "a", NEW, None).unwrap_err();
        assert!(std::fs::read_to_string(&secret).unwrap().ends_with("No."));
    }

    #[test]
    fn a_guide_stands_beside_its_skill() {
        let home = tempfile::tempdir().unwrap();
        let guide = Some(("designs.md", "# Designs\nNew."));
        let folder = home.path().join(".x/skills/a");
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join("designs.md"), "# Designs\nOld.").unwrap();
        put(home.path(), &[".x", "skills"], "a", NEW, guide).unwrap();
        let read = |name: &str| std::fs::read_to_string(folder.join(name)).unwrap();
        assert_eq!(
            (read("designs.md"), read("SKILL.md")),
            ("# Designs\nNew.".into(), NEW.into())
        );
        // Somebody else's isn't touched, and the skill that would point to it isn't put there.
        std::fs::write(folder.join("designs.md"), "Mine").unwrap();
        std::fs::remove_file(folder.join("SKILL.md")).unwrap();
        put(home.path(), &[".x", "skills"], "a", NEW, guide).unwrap_err();
        assert_eq!(read("designs.md"), "Mine");
        assert!(!folder.join("SKILL.md").exists());
    }
}
