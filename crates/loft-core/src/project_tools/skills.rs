// Added for Aere Agents.
//! Aere's skills, in each agent's own skills folder: the tools' words are
//! short because these say the rest.

use super::Core;
use crate::lock;
use aere_tools::skill::Skill;
use aere_tools::{Role, Seat};
use loft_protocol::{HarnessId, Thread};
use std::io::{ErrorKind, Read as _, Write as _};
use std::path::{Path, PathBuf};

/// Where an agent reads the person's skills, under their home folder. `None`:
/// nobody knows.
fn folder(agent: &HarnessId) -> Option<&'static [&'static str]> {
    Some(match agent.as_str() {
        HarnessId::CLAUDE => &[".claude", "skills"],
        HarnessId::CODEX => &[".agents", "skills"],
        HarnessId::ANTIGRAVITY => &[".gemini", "skills"],
        HarnessId::COPILOT => &[".copilot", "skills"],
        HarnessId::OPENCODE => &[".config", "opencode", "skills"],
        _ => return None,
    })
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
    pub(crate) fn give_skills(&self, me: &Thread) -> Vec<Skill> {
        let seat = self.seat(me);
        let home = self.opts().skills_home.as_deref();
        let place = folder(&me.harness).zip(home);
        let is_there = |skill: Skill| {
            let Some((folder, home)) = place else {
                return false;
            };
            let mut given = lock(&self.skills);
            *given.entry((folder, skill.name())).or_insert_with(|| {
                let text = skill.text(cfg!(target_os = "macos"));
                let put = put(home, folder, skill.name(), &text);
                if let Err(err) = &put {
                    tracing::warn!(agent = %me.harness, skill = skill.name(), %err, "a skill isn't there");
                }
                put.is_ok()
            })
        };
        of_seat(seat).filter(|skill| !is_there(*skill)).collect()
    }
}

/// `(where agents read skills, a skill's name)`, and whether it is there.
pub(crate) type Given = std::collections::HashMap<(&'static [&'static str], &'static str), bool>;

/// Only where the person's own folders lead, and over nothing but an earlier
/// version of the same skill.
fn put(home: &Path, folder: &[&str], name: &str, text: &str) -> std::io::Result<()> {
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
    let file = at.join("SKILL.md");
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
        if !old.starts_with(format!("---\nname: {name}\n").as_bytes()) {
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
    let mut new = new.tempfile_in(&at)?;
    new.write_all(text.as_bytes())?;
    new.persist(&file)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const FOLDER: &[&str] = &[".config", "opencode", "skills"];
    const NEW: &str = "---\nname: a\n---\nNew.";

    #[test]
    fn a_skill_is_put_there_and_replaced() {
        let home = tempfile::tempdir().unwrap();
        let file = home.path().join(".config/opencode/skills/a/SKILL.md");
        put(home.path(), FOLDER, "a", "---\nname: a\n---\nOld.").unwrap();
        put(home.path(), FOLDER, "a", NEW).unwrap();
        put(home.path(), FOLDER, "a", NEW).unwrap();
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
        put(home.path(), FOLDER, "a", NEW).unwrap_err();
        assert!(std::fs::read_to_string(&file).unwrap().contains("person"));
    }

    #[cfg(unix)]
    #[test]
    fn links_lead_nowhere_else() {
        use std::os::unix::fs::symlink;
        let home = tempfile::tempdir().unwrap();
        let out = tempfile::tempdir().unwrap();
        symlink(out.path(), home.path().join(".config")).unwrap();
        put(home.path(), FOLDER, "a", NEW).unwrap_err();
        assert_eq!(std::fs::read_dir(out.path()).unwrap().count(), 0);

        // The person keeps their settings elsewhere in it.
        std::fs::create_dir_all(home.path().join("dotfiles/a")).unwrap();
        symlink(home.path().join("dotfiles"), home.path().join("skills")).unwrap();
        put(home.path(), &["skills"], "a", NEW).unwrap();
        let there = home.path().join("dotfiles/a/SKILL.md");
        assert_eq!(std::fs::read_to_string(&there).unwrap(), NEW);

        let secret = out.path().join("secret");
        std::fs::write(&secret, "---\nname: a\n---\nNo.").unwrap();
        std::fs::remove_file(&there).unwrap();
        symlink(&secret, &there).unwrap();
        put(home.path(), &["skills"], "a", NEW).unwrap_err();
        assert!(std::fs::read_to_string(&secret).unwrap().ends_with("No."));
    }
}
