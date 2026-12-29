//! The engine's own tools that stand for many actions.

/// What the engine's own tools are called in front of agents.
pub const OURS: &str = "mcp__agentloft__";

/// `tool` is one of the engine's own that stands for many actions: what a yes to all of it covers. An agent remembers a yes by the tool's
/// name, whichever action it was given for, so every card with such a yes says it, here and on another computer.
pub fn many_actions(tool: &str) -> Option<&'static str> {
    match tool.strip_prefix(OURS)? {
        "browser_act" => Some("everything it does in Aere's browser"),
        "device" => Some("everything it does on devices"),
        "automation" => Some("everything it does with automations"),
        "secret" => Some("asking for secrets and deleting them"),
        _ => None,
    }
}
