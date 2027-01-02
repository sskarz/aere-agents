// Added for Aere Agents.
//! A chat moves to its agent's new version (`agent_versions.rs`) as soon as
//! nothing goes on in it: its agent is ended as one that had nothing to do
//! for long, and the next message starts the new one.
//!
//! It is looked at once each time the agent has had nothing to do and said
//! nothing for `CoreOptions::version_wait` (`word_wait` once what it had in
//! the background is done), when a message comes later than that, and when a
//! new version turned out to start.

use super::ThreadActor;
use crate::agent_versions::Installed;
use loft_protocol::HarnessId;
use tokio::time::Instant;

impl ThreadActor {
    /// After every command and event.
    pub(super) fn count_free_time(&mut self) {
        if !self.can_rest() {
            self.version_look.free_since = None;
            self.version_look.was_waiting = !self.thread.waiting_on.is_empty();
        } else if self.version_look.free_since.is_none() {
            self.version_look.free_since = Some(Instant::now());
            self.version_look.looked = false;
        }
    }

    /// How long the agent gets to say something of its own accord. Its model
    /// has to answer first when work of its own in the background is done.
    fn version_wait(&self) -> std::time::Duration {
        match self.version_look.was_waiting {
            true => self.core.opts().word_wait,
            false => self.core.opts().version_wait,
        }
    }

    /// When to look whether there is a new version.
    pub(super) fn look_for_version_at(&self) -> Option<Instant> {
        let since = self
            .version_look
            .free_since
            .filter(|_| !self.version_look.looked)?;
        Some(since + self.version_wait())
    }

    pub(super) fn is_free_for_version(&self) -> bool {
        let wait = self.version_wait();
        self.version_look
            .free_since
            .is_some_and(|since| since.elapsed() >= wait)
            && self.can_rest()
    }

    /// Whether the agent that runs is still what is installed.
    pub(super) fn installed(&mut self) -> Installed {
        self.version_look.looked = true;
        match (self.session_state.harness(), self.session_state.program()) {
            (Some(agent), Some(program)) => self.core.is_installed(agent, program),
            _ => Installed::Same,
        }
    }

    /// One of `agent`'s turned out to start, or to have been replaced.
    pub(super) fn look_again_for_version(&mut self, agent: &HarnessId) {
        if self.session_state.harness() == Some(agent) {
            self.version_look.looked = false;
        }
    }

    pub(super) async fn move_to_new_version(&mut self) {
        tracing::info!(thread = %self.thread.id, "its agent has a new version: the next message starts it");
        self.stop_session().await;
    }
}
