//! What an agent has in the person's own settings, for every chat, and one project's chats go without.
//!
//! ```text
//! <kits>/<project>/shared.json    the names of those servers, by the agent
//! ```
//!
//! Nothing is written into the agent's settings for it.

use crate::{Kit, Refusal, no, read};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::io;

/// Of each agent's: more than anybody has.
const MOST: usize = 300;
/// Characters of a name.
const LONGEST: usize = 300;

/// Names of servers, by the agent whose settings have them.
pub type ByAgent = BTreeMap<String, BTreeSet<String>>;

/// `shared.json`
#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(default)]
struct Shared {
    off: ByAgent,
}

impl Kit {
    /// The servers that this project's chats go without.
    pub fn off_here(&self) -> Result<ByAgent, Refusal> {
        match read(&self.folder.join("shared.json"))? {
            // (Never written over when it can't be read: what the person turned off would be on again.)
            Some(text) => match serde_json::from_str::<Shared>(&text) {
                Ok(shared) => Ok(shared.off),
                Err(err) => no(format!(
                    "The list of your agents’ tools that are off in this project is damaged: {err}"
                )),
            },
            None => Ok(ByAgent::new()),
        }
    }

    /// Whether anything is another way now.
    fn change_off(
        &self,
        change: impl FnOnce(&mut ByAgent) -> Result<(), Refusal>,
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
        let text = serde_json::to_vec_pretty(&Shared { off }).map_err(io::Error::other)?;
        loft_config::replace_private(&file, &text)?;
        Ok(true)
    }

    /// The server `name` that `agents` have, in this project.
    pub fn turn_here(&self, name: &str, agents: &[String], is_on: bool) -> Result<bool, Refusal> {
        if name.is_empty() || name.chars().count() > LONGEST {
            return no("It has no name that Aere can keep.");
        }
        self.change_off(|off| {
            for agent in agents {
                let names = off.entry(agent.clone()).or_default();
                if is_on {
                    names.remove(name);
                } else {
                    names.insert(name.to_owned());
                }
                if names.len() > MOST {
                    return no(format!("At most {MOST} can be off in a project."));
                }
            }
            Ok(())
        })
    }

    /// Forgets the names that aren't in their agent's settings any more, so that another server that is given such a name later isn't off
    /// without the person knowing. An agent that isn't in `has` keeps its own.
    pub fn forget_gone(&self, has: &ByAgent) -> Result<bool, Refusal> {
        self.change_off(|off| {
            for (agent, names) in off {
                if let Some(has) = has.get(agent) {
                    names.retain(|name| has.contains(name));
                }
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

    fn names<const N: usize>(names: [&str; N]) -> BTreeSet<String> {
        names.map(str::to_owned).into()
    }

    #[test]
    fn a_server_is_off_in_one_project_until_it_is_on_or_gone() {
        let dir = tempfile::tempdir().unwrap();
        let kits = Kits::new(dir.path().join("kits"));
        let (kit, other) = (kits.of(Uuid::from_u128(1)), kits.of(Uuid::from_u128(2)));
        assert!(kit.off_here().unwrap().is_empty());
        let both = ["claude".to_owned(), "codex".to_owned()];
        assert!(kit.turn_here("one", &both, false).unwrap());
        assert!(!kit.turn_here("one", &both, false).unwrap());
        kit.turn_here("two", &both[..1], false).unwrap();
        let off = kit.off_here().unwrap();
        assert_eq!(off["claude"], names(["one", "two"]));
        assert_eq!(off["codex"], names(["one"]));
        assert!(other.off_here().unwrap().is_empty());

        // Codex's settings can't be read now.
        let has = ByAgent::from([("claude".to_owned(), names(["two", "three"]))]);
        assert!(kit.forget_gone(&has).unwrap());
        assert!(!kit.forget_gone(&has).unwrap());
        let off = kit.off_here().unwrap();
        assert_eq!(off["claude"], names(["two"]));
        assert_eq!(off["codex"], names(["one"]));

        kit.turn_here("two", &both, true).unwrap();
        kit.turn_here("one", &both, true).unwrap();
        assert!(kit.off_here().unwrap().is_empty());
        assert!(
            !dir.path()
                .join("kits")
                .join(Uuid::from_u128(1).to_string())
                .join("shared.json")
                .exists()
        );
    }

    #[test]
    fn a_damaged_list_is_never_written_over() {
        let dir = tempfile::tempdir().unwrap();
        let kit = Kits::new(dir.path().into()).of(Uuid::from_u128(1));
        kit.turn_here("one", &["claude".to_owned()], false).unwrap();
        let file = kit.folder.join("shared.json");
        std::fs::write(&file, "{ half").unwrap();
        assert!(kit.off_here().is_err());
        assert!(kit.turn_here("two", &["claude".to_owned()], false).is_err());
        assert!(kit.forget_gone(&ByAgent::new()).is_err());
        assert_eq!(std::fs::read_to_string(file).unwrap(), "{ half");
        assert!(kit.turn_here("", &[], false).is_err());
    }
}
