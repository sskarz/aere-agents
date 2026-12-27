// Added for Aere Agents.
//! Open chats take their agent's new version by themselves, whoever installed
//! it: Aere, the agent itself, or the person in a terminal.
//!
//! A chat keeps which [`Program`] its agent was started from. When it is
//! looked at again and is another one, the new one is first tried by itself:
//! one that doesn't start takes no chat along. Then each chat whose agent has
//! nothing to do ends it (`thread/new_version.rs`), and the next message
//! starts the new one with the same conversation.
//!
//! Not seen: a launcher that stays the same while what it starts changes
//! (Volta, asdf). Such a chat moves when its agent is ended for having had
//! nothing to do.

use crate::thread::ThreadCmd;
use crate::{Core, agent_env, harness_config, in_no_project, lock};
use loft_protocol::{AgentStep, HarnessId};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

/// When one that didn't start is tried again. Only half of it may have been
/// there.
const AGAIN: Duration = Duration::from_secs(10 * 60);
/// How long one that was just installed gets to say its version. A Mac looks
/// through all of it first.
const FIRST_START: Duration = Duration::from_secs(120);
/// When one that was replaced while it was tried is looked at again.
const CHANGES: Duration = Duration::from_millis(if cfg!(test) { 10 } else { 10_000 });
/// How often in a row, before it gets as long as one that didn't start.
pub(crate) const MOST_CHANGES: u8 = 3;
/// Of what an agent says when it doesn't start.
const LONGEST_REASON: usize = 300;

/// A program as it is on the disk. npm gives every file the same date, and
/// puts a new one in the place of the old: the file's own number tells.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Program {
    /// Behind every link: most installers keep a folder for each version.
    path: PathBuf,
    size: u64,
    changed: Option<SystemTime>,
    number: u64,
}

impl Program {
    fn at(program: &Path) -> Option<Self> {
        let path = loft_config::canonicalize(program).ok()?;
        let about = std::fs::metadata(&path).ok()?;
        #[cfg(unix)]
        let number = std::os::unix::fs::MetadataExt::ino(&about);
        #[cfg(not(unix))]
        let number = 0;
        Some(Self {
            path,
            size: about.len(),
            changed: about.modified().ok(),
            number,
        })
    }
}

/// How the last new program of an agent did.
pub(crate) enum Tried {
    /// `changed`: how often in a row it was another one after its start.
    Now {
        changed: u8,
    },
    Starts,
    Fails {
        at: Instant,
        why: String,
    },
    /// It isn't the one that was tried any more, so often in a row.
    Changed {
        at: Instant,
        times: u8,
    },
}

pub(crate) type TriedVersions = Mutex<HashMap<HarnessId, (Program, Tried)>>;

/// Whether an agent that runs is still the installed one.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Installed {
    Same,
    /// Another one, which starts.
    New,
    /// Another one that doesn't start, or nobody knows yet.
    Unsure,
}

impl Core {
    /// What `agent` would be started from now.
    pub(crate) fn program_of(&self, agent: &HarnessId) -> Option<Program> {
        Program::at(&self.harness_bin(agent).ok()?)
    }

    /// Whether `had`, which runs, is still what is installed. One nobody has
    /// tried is tried now, and the chats hear when it starts.
    pub(crate) fn is_installed(self: &Arc<Self>, agent: &HarnessId, had: &Program) -> Installed {
        // One that is gone may be on its way out, or the next one in.
        let Some(now) = self.program_of(agent) else {
            return Installed::Unsure;
        };
        if now == *had {
            return Installed::Same;
        }
        // Half of the new one may be there.
        if self.is_being_replaced(agent) {
            return Installed::Unsure;
        }
        let mut tried = lock(&self.tried_versions);
        let mut changed = 0;
        match tried.get(agent) {
            Some((_, Tried::Changed { at, times })) => {
                // It may change with every start: then it would be started for ever.
                let pause = if *times < MOST_CHANGES {
                    CHANGES
                } else {
                    AGAIN
                };
                if at.elapsed() < pause {
                    return Installed::Unsure;
                }
                changed = *times;
            }
            Some((program, how)) if *program == now => match how {
                Tried::Starts => return Installed::New,
                Tried::Fails { at, .. } if at.elapsed() >= AGAIN => {}
                _ => return Installed::Unsure,
            },
            _ => {}
        }
        tried.insert(agent.clone(), (now.clone(), Tried::Now { changed }));
        drop(tried);
        let (core, agent) = (self.clone(), agent.clone());
        tokio::spawn(async move { core.try_version(&agent, now).await });
        Installed::Unsure
    }

    /// `agent` was updated here: try it, whatever became of that before.
    pub(crate) async fn take_new_version(&self, agent: &HarnessId) {
        let Some(program) = self.program_of(agent) else {
            return;
        };
        lock(&self.tried_versions)
            .insert(agent.clone(), (program.clone(), Tried::Now { changed: 0 }));
        self.try_version(agent, program).await;
    }

    /// Why the `agent` that is installed now doesn't start, if that was seen.
    pub(crate) fn why_it_fails(&self, agent: &HarnessId) -> Option<String> {
        let now = self.program_of(agent)?;
        match lock(&self.tried_versions).get(agent) {
            Some((program, Tried::Fails { why, .. })) if *program == now => Some(why.clone()),
            _ => None,
        }
    }

    fn is_being_replaced(&self, agent: &HarnessId) -> bool {
        lock(&self.updating).contains(agent.as_str())
            || self.agent_setups().borrow().iter().any(|one| {
                one.harness == *agent
                    && matches!(
                        one.step,
                        AgentStep::Downloading { .. } | AgentStep::Unpacking | AgentStep::Starting
                    )
            })
    }

    async fn try_version(&self, agent: &HarnessId, program: Program) {
        let done = self.does_it_start(agent).await;
        // It may have been replaced meanwhile: then that one is tried when a
        // chat looks again.
        let is_that = self.program_of(agent).as_ref() == Some(&program);
        {
            let mut tried = lock(&self.tried_versions);
            let changed = match tried.get(agent) {
                Some((of, Tried::Now { changed })) if *of == program => *changed,
                Some((of, _)) if *of == program => 0,
                _ => return,
            };
            let how = match done {
                Ok(()) => Tried::Starts,
                Err(why) => {
                    tracing::warn!(agent = agent.as_str(), %why, "a new version doesn't start: open chats stay on the one before");
                    let at = Instant::now();
                    Tried::Fails { at, why }
                }
            };
            let how = if is_that {
                how
            } else {
                let (at, times) = (Instant::now(), changed.saturating_add(1));
                Tried::Changed { at, times }
            };
            tried.insert(agent.clone(), (program, how));
        }
        // Who looked at the agent meanwhile didn't know this yet.
        self.forget_status(agent);
        if !is_that {
            // Not at once: it may change with every start.
            tokio::time::sleep(CHANGES).await;
        }
        self.look_for_versions(agent);
    }

    /// The chats with `agent` look whether they can move to a new version.
    pub(crate) fn look_for_versions(&self, agent: &HarnessId) {
        let threads: Vec<_> = lock(&self.threads).values().cloned().collect();
        for thread in threads {
            let agent = agent.clone();
            let _ = thread.send(ThreadCmd::NewVersion { agent });
        }
    }

    /// Starts it as a chat would, without one. What went wrong is for the
    /// person.
    async fn does_it_start(&self, agent: &HarnessId) -> Result<(), String> {
        let binary = self
            .harness_bin(agent)
            .map_err(|name| format!("`{name}` isn't there."))?;
        let env = agent_env(&self.env(), &harness_config(&self.config(), agent));
        // The first start can take long. That it says no version doesn't
        // matter: not every agent the person added has one.
        let mut first = tokio::process::Command::new(&binary);
        first.arg("--version").env_clear().envs(&env);
        in_no_project(first.as_std_mut(), &env);
        first.stdin(std::process::Stdio::null());
        let said = loft_harness::process::output_within(&mut first, FIRST_START).await;
        let Some(harness) = self.harness(agent) else {
            return Ok(());
        };
        let starts = tokio::task::spawn_blocking(move || harness.starts(&env, &binary)).await;
        let why = match starts {
            Ok(Ok(())) => return Ok(()),
            Ok(Err(err)) => format!("{err:#}"),
            Err(err) => err.to_string(),
        };
        // What the program says itself is more use than that it is silent.
        let said = match said {
            Ok(Some(said)) if !said.status.success() => {
                crate::sign_in::last_line(&String::from_utf8_lossy(&said.stderr))
            }
            _ => String::new(),
        };
        let why = if said.is_empty() { why } else { said };
        let why = why.replace(char::is_control, " ");
        Err(why.chars().take(LONGEST_REASON).collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_program_put_in_place_of_another_is_another() {
        let dir = tempfile::tempdir().unwrap();
        let (program, next) = (dir.path().join("agent"), dir.path().join("next"));
        // As npm does it: as long, and with the same date.
        let day = SystemTime::UNIX_EPOCH + Duration::from_secs(500_000_000);
        for (file, text) in [(&program, "one"), (&next, "two")] {
            std::fs::write(file, text).unwrap();
            let file = std::fs::File::options().write(true).open(file).unwrap();
            file.set_modified(day).unwrap();
        }
        let had = Program::at(&program).unwrap();
        assert_eq!(Program::at(&program), Some(had.clone()));
        // (Windows has no such number. There npm writes a launcher anew,
        // with the date of that day.)
        #[cfg(not(unix))]
        std::fs::write(&next, "longer").unwrap();
        std::fs::rename(&next, &program).unwrap();
        assert_ne!(Program::at(&program), Some(had));
        std::fs::remove_file(&program).unwrap();
        assert_eq!(Program::at(&program), None);
    }

    #[cfg(unix)]
    #[test]
    fn a_link_that_leads_elsewhere_is_another_program() {
        let dir = tempfile::tempdir().unwrap();
        let link = dir.path().join("agent");
        let versions = ["1", "2"].map(|v| dir.path().join(v));
        let had = versions.map(|version| {
            std::fs::write(&version, "agent").unwrap();
            let _ = std::fs::remove_file(&link);
            std::os::unix::fs::symlink(&version, &link).unwrap();
            Program::at(&link).unwrap()
        });
        assert_ne!(had[0], had[1]);
    }
}
