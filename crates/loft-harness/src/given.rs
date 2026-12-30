// Changed for Aere Agents: new here.
//! What the person gave a project for its agents: words, folders and skills.
//! Each agent is told in its own way, and nothing of ours is added to it.

use std::path::PathBuf;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Given {
    /// The person's words for every chat of the project, as they wrote them.
    pub instructions: Option<Instructions>,
    /// Folders the agent may work in as it may in its own.
    pub folders: Vec<PathBuf>,
    /// One of them came since the agent last started in this conversation:
    /// that it can't be given them is said again.
    pub has_new_folders: bool,
    pub skills: Option<Skills>,
    /// Whole plugins, each a folder, for an agent that [takes](Takes) them.
    /// Their MCP servers aren't in them: those are the project's tools.
    pub plugins: Vec<PathBuf>,
    /// Servers of the agent's own settings that it starts without
    /// ([`own`](crate::own)), by their names.
    pub without: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Instructions {
    pub text: String,
    /// The same in a file, for an agent that [takes](Takes) them from one.
    pub file: Option<PathBuf>,
}

/// A copy of the project's skills, laid out as the agent [takes](Takes) them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Skills {
    /// For an agent that looks for skills in every folder it works in.
    pub root: PathBuf,
    /// The folder in it that holds them.
    pub folder: PathBuf,
}

/// How an agent takes the person's words.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Words {
    Text,
    File,
}

/// Where in a folder an agent looks for skills.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SkillsIn {
    /// `.claude/skills`
    Claude,
    /// `.agents/skills`
    Agents,
}

/// What of [`Given`] an agent can be told. Some say only as they start that
/// they can't after all: then the session says so.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Takes {
    pub instructions: Option<Words>,
    pub skills: Option<SkillsIn>,
    /// Claude Code's plugins, whole. Else it gets the skills in them.
    pub plugins: bool,
    pub folders: bool,
    /// It can start one chat without a server of its own settings.
    pub without: bool,
}

/// Said when an agent that could leave them out this time can't.
pub fn leaves_none_out(agent: &str) -> String {
    format!(
        "{agent} can’t leave out the tools you turned off in this project, so they are on in this chat."
    )
}

/// What the person reads when an agent goes without some of it.
pub fn goes_without(agent: &str, what: &[&str]) -> Option<String> {
    let what = match what {
        [] => return None,
        // (They can be the chat's alone.)
        ["folders"] => return Some(goes_without_folders(agent)),
        [one] => (*one).to_owned(),
        [first @ .., last] => format!("{} or {last}", first.join(", ")),
    };
    Some(format!("{agent} can’t be given this project’s {what}."))
}

/// The same about folders alone.
pub fn goes_without_folders(agent: &str) -> String {
    format!("{agent} can’t be given more folders than the one it works in.")
}

#[cfg(test)]
mod tests {
    use super::goes_without;

    #[test]
    fn what_is_missing_is_said_in_a_sentence() {
        let says = |what: &[&str]| goes_without("Kiro", what).unwrap_or_default();
        assert_eq!(says(&[]), "");
        assert_eq!(
            says(&["folders"]),
            "Kiro can’t be given more folders than the one it works in."
        );
        assert_eq!(
            says(&["skills"]),
            "Kiro can’t be given this project’s skills."
        );
        assert_eq!(
            says(&["instructions", "folders", "skills"]),
            "Kiro can’t be given this project’s instructions, folders or skills."
        );
    }
}
