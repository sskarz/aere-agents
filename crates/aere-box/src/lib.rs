//! The rules of the message box, with no window: lists that go on by themselves ([`lists`]), writing to an agent while it
//! works ([`queue`]), each agent's own "/" commands ([`commands`]), and which pasted text folds ([`paste`]).
//!
//! The words, keys and numbers are those of the Mac app, which took them from each agent's own terminal.

pub mod commands;
pub mod lists;
pub mod paste;
pub mod queue;

/// The agents whose own rules and commands are known. Others (Kiro, an agent the person set up) have none: the box keeps
/// to its plain rules with them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Agent {
    Claude,
    Codex,
    OpenCode,
    Antigravity,
    Copilot,
}

impl Agent {
    pub const ALL: [Agent; 5] = [
        Agent::Claude,
        Agent::Codex,
        Agent::OpenCode,
        Agent::Antigravity,
        Agent::Copilot,
    ];

    /// `id`: as the engine names its harness.
    pub fn of(id: &str) -> Option<Agent> {
        Agent::ALL.into_iter().find(|agent| agent.id() == id)
    }

    pub fn id(self) -> &'static str {
        match self {
            Agent::Claude => "claude",
            Agent::Codex => "codex",
            Agent::OpenCode => "opencode",
            Agent::Antigravity => "antigravity",
            Agent::Copilot => "copilot",
        }
    }
}
