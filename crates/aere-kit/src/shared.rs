//! What an agent has in the person's own settings, for every chat, and one project's chats go without.
//!
//! ```text
//! <kits>/<project>/shared.json    the names of that, by the agent: servers in `off`, the rest in `more`
//! ```
//!
//! Nothing is written into the agent's settings for it.

use crate::{Kit, Refusal, no, read};
use loft_protocol::{HarnessId, LeftOut, LeftOutBy};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::io;

/// Of each agent's: more than anybody has.
const MOST: usize = 600;
/// Characters of a name, which may be a path.
const LONGEST: usize = 1_000;

/// Names of servers, by the agent whose settings have them.
pub type ByAgent = BTreeMap<String, BTreeSet<String>>;

/// `shared.json`
#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(default)]
struct Shared {
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    off: BTreeMap<HarnessId, BTreeSet<String>>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    more: LeftOutBy,
}

impl Shared {
    fn of(mut more: LeftOutBy) -> Self {
        let mut off = BTreeMap::new();
        for (agent, names) in &mut more {
            let servers = std::mem::take(&mut names.servers);
            if !servers.is_empty() {
                off.insert(agent.clone(), servers);
            }
        }
        more.retain(|_, names| !names.is_empty());
        Self { off, more }
    }

    fn all(self) -> LeftOutBy {
        let mut all = self.more;
        for (agent, servers) in self.off {
            all.entry(agent).or_default().servers.extend(servers);
        }
        all
    }
}

impl Kit {
    /// What this project's chats go without.
    pub fn off_here(&self) -> Result<LeftOutBy, Refusal> {
        match read(&self.folder.join("shared.json"))? {
            // (Never written over when it can't be read: what the person turned off would be on again.)
            Some(text) => match serde_json::from_str::<Shared>(&text) {
                Ok(shared) => Ok(shared.all()),
                Err(err) => no(format!(
                    "The list of your agents’ tools that are off in this project is damaged: {err}"
                )),
            },
            None => Ok(LeftOutBy::new()),
        }
    }

    /// Whether anything is another way now.
    fn change_off(
        &self,
        change: impl FnOnce(&mut LeftOutBy) -> Result<(), Refusal>,
    ) -> Result<bool, Refusal> {
        let _alone = self.alone();
        let before = self.off_here()?;
        let mut off = before.clone();
        change(&mut off)?;
        off.retain(|_, names| !names.is_empty());
        if off == before {
            return Ok(false);
        }
        let file = self.folder.join("shared.json");
        if off.is_empty() {
            return match std::fs::remove_file(file) {
                Err(err) if err.kind() != io::ErrorKind::NotFound => Err(err.into()),
                _ => Ok(true),
            };
        }
        self.make()?;
        let text = serde_json::to_vec_pretty(&Shared::of(off)).map_err(io::Error::other)?;
        loft_config::replace_private(&file, &text)?;
        Ok(true)
    }

    /// `parts` of what agents have, in this project.
    pub fn turn_here(&self, parts: &LeftOutBy, is_on: bool) -> Result<bool, Refusal> {
        let is_odd = |name: &String| name.is_empty() || name.chars().count() > LONGEST;
        if parts.values().flat_map(LeftOut::names).any(is_odd) {
            return no("It has no name that Aere can keep.");
        }
        self.change_off(|off| {
            for (agent, part) in parts {
                let names = off.entry(agent.clone()).or_default();
                if is_on {
                    names.remove(part);
                } else {
                    names.add(part);
                }
                if names.count() > MOST {
                    return no(format!("At most {MOST} can be off in a project."));
                }
            }
            Ok(())
        })
    }

    /// Forgets what of an agent's isn't any more, as `is_gone` says, so that another one that is given such a name later isn't off without
    /// the person knowing.
    pub fn forget_gone(
        &self,
        is_gone: impl Fn(&HarnessId, &LeftOut) -> LeftOut,
    ) -> Result<bool, Refusal> {
        self.change_off(|off| {
            for (agent, names) in off {
                let gone = is_gone(agent, names);
                names.remove(&gone);
            }
            Ok(())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Kits;
    use uuid::Uuid;

    fn servers<const N: usize>(agents: &[&str], names: [&str; N]) -> LeftOutBy {
        let of = |agent: &&str| (HarnessId((*agent).into()), LeftOut::of_servers(names));
        agents.iter().map(of).collect()
    }

    #[test]
    fn a_server_is_off_in_one_project_until_it_is_on_or_gone() {
        let dir = tempfile::tempdir().unwrap();
        let kits = Kits::new(dir.path().join("kits"));
        let (kit, other) = (kits.of(Uuid::from_u128(1)), kits.of(Uuid::from_u128(2)));
        assert!(kit.off_here().unwrap().is_empty());
        let (both, one, two) = (["claude", "codex"], ["one"], ["two"]);
        assert!(kit.turn_here(&servers(&both, one), false).unwrap());
        assert!(!kit.turn_here(&servers(&both, one), false).unwrap());
        kit.turn_here(&servers(&["claude"], two), false).unwrap();
        let mut all = servers(&["claude"], ["one", "two"]);
        all.extend(servers(&["codex"], one));
        assert_eq!(kit.off_here().unwrap(), all);
        assert!(other.off_here().unwrap().is_empty());

        // Codex's settings can't be read now.
        let is_gone = |agent: &HarnessId, _: &LeftOut| match agent.as_str() {
            "claude" => LeftOut::of_servers(one),
            _ => LeftOut::default(),
        };
        assert!(kit.forget_gone(is_gone).unwrap());
        assert!(!kit.forget_gone(is_gone).unwrap());
        let mut all = servers(&["claude"], two);
        all.extend(servers(&["codex"], one));
        assert_eq!(kit.off_here().unwrap(), all);

        kit.turn_here(&servers(&both, ["one", "two"]), true)
            .unwrap();
        assert!(kit.off_here().unwrap().is_empty());
        let folder = dir.path().join("kits").join(Uuid::from_u128(1).to_string());
        assert!(!folder.join("shared.json").exists());
    }

    #[test]
    fn plugins_skills_and_apps_are_kept_beside_the_servers() {
        let dir = tempfile::tempdir().unwrap();
        let kit = Kits::new(dir.path().into()).of(Uuid::from_u128(1));
        let mut part = LeftOut::of_servers(["one"]);
        part.add(&LeftOut::of_plugins(["notes@acme"]));
        part.add(&LeftOut::of_skills(["pdf"]));
        part.add(&LeftOut::of_apps(["asdk_1"]));
        let all = LeftOutBy::from([(HarnessId("codex".into()), part)]);
        kit.turn_here(&all, false).unwrap();
        assert_eq!(kit.off_here().unwrap(), all);
        let file = kit.folder.join("shared.json");
        let text: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
        // As it was before there was more than servers.
        assert_eq!(text["off"], serde_json::json!({ "codex": ["one"] }));
        std::fs::write(&file, r#"{"off": {"codex": ["one"]}}"#).unwrap();
        assert_eq!(kit.off_here().unwrap(), servers(&["codex"], ["one"]));
    }

    #[test]
    fn a_damaged_list_is_never_written_over() {
        let dir = tempfile::tempdir().unwrap();
        let kit = Kits::new(dir.path().into()).of(Uuid::from_u128(1));
        kit.turn_here(&servers(&["claude"], ["one"]), false)
            .unwrap();
        let file = kit.folder.join("shared.json");
        std::fs::write(&file, "{ half").unwrap();
        assert!(kit.off_here().is_err());
        assert!(
            kit.turn_here(&servers(&["claude"], ["two"]), false)
                .is_err()
        );
        assert!(kit.forget_gone(|_, _| LeftOut::default()).is_err());
        assert_eq!(std::fs::read_to_string(file).unwrap(), "{ half");
        assert!(kit.turn_here(&servers(&["claude"], [""]), false).is_err());
    }
}
