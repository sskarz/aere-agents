// Changed for Aere Agents.
//! Which agents say how much of their plan is left (Settings ▸ Usage).

use crate::store::AppStore;
use loft_protocol::{HarnessId, ThreadStatus};

/// The agents whose plan limits can be asked for.
pub(crate) const LIMIT_AGENTS: [(&str, &str); 4] = [
    (HarnessId::CLAUDE, "Claude Code"),
    (HarnessId::CODEX, "Codex"),
    (HarnessId::ANTIGRAVITY, "Antigravity"),
    (HarnessId::OPENCODE, "OpenCode"),
];

/// OpenCode says how much of its Go plan is used only of its own account.
pub(crate) const SIGN_IN_TO_OPENCODE: &str = "Sign in to OpenCode to see its limits.";

/// Whether `agent` is enabled and installed (or has an active thread if the
/// initial CLI probe hasn't answered yet).
pub(crate) fn limit_agent_available(store: &AppStore, agent: &str) -> bool {
    if store.disabled_agents.contains(agent) {
        return false;
    }
    if let Some(status) = store.harness_status.get(&HarnessId(agent.into())) {
        return status.installed;
    }
    store
        .workspace
        .threads
        .iter()
        .any(|t| t.harness.as_str() == agent && t.status != ThreadStatus::Archived)
}
