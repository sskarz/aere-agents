//! The skills that go with the tools: a `SKILL.md` for each, put into every agent's own skills folder. The tools' words stay
//! short because these say the rest, and an agent reads one only when it needs it.

use std::borrow::Cow;

/// The way to the person's other machines ([`OTHER_MACHINES_TEXT`]). Codex often shows its model no more of a skill than its name, so that
/// says what it is for. The Mac app's is another one, as the program is.
pub const OTHER_MACHINES: &str = "aere-ssh-to-other-machines";
pub const OTHER_MACHINES_TEXT: &str = include_str!("../skills/aere-ssh-to-other-machines.md");

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Skill {
    /// For a project's coordinator and threads.
    Projects,
    /// For every chat.
    Artifacts,
    /// For chats outside projects.
    Memory,
}

impl Skill {
    pub const ALL: [Self; 3] = [Self::Projects, Self::Artifacts, Self::Memory];

    /// Its folder, and its name in the text.
    pub fn name(self) -> &'static str {
        match self {
            Self::Projects => "aere-projects",
            Self::Artifacts => "aere-artifacts",
            Self::Memory => "aere-memory",
        }
    }

    /// A file beside it that it points to, which only an agent that needs it reads: its name and its text. Its first line is Aere's mark.
    pub fn guide(self) -> Option<(&'static str, &'static str)> {
        (self == Self::Artifacts).then_some((
            "designs.md",
            include_str!("../skills/aere-artifacts-designs.md"),
        ))
    }

    /// `on_mac`: the bytes that the Mac app installs. Two Aeres on one Mac share the agents' skills folders, and would go on
    /// replacing each other's file if theirs weren't the same.
    pub fn text(self, on_mac: bool) -> Cow<'static, str> {
        let text = match self {
            Self::Projects => include_str!("../skills/aere-projects.md"),
            Self::Artifacts => include_str!("../skills/aere-artifacts.md"),
            Self::Memory => include_str!("../skills/aere-memory.md"),
        };
        if on_mac {
            text.into()
        } else {
            text.replace("this Mac", "this computer").into()
        }
    }
}
