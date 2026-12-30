//! What an agent asks to change about its project. Its card shows all of it, and only a [`crate::Request::Approve`] says yes to it.

use std::fmt;

use serde::{Deserialize, Serialize};

/// The longest a key may be, in characters as people count them.
pub const MAX_KEY_CHARACTERS: usize = 8_000;

#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AskedChange {
    /// The project's name.
    pub project: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool: Option<AskedTool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub skill: Option<AskedSkill>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub instructions: Option<AskedInstructions>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub models: Option<Vec<AskedModel>>,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AskedTool {
    pub name: String,
    /// The command it runs, or its web address.
    pub target: String,
    /// It runs a program on that machine.
    pub is_program: bool,
    /// The names of the keys the person has to type for a yes.
    pub keys: Vec<String>,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AskedSkill {
    pub name: String,
    pub summary: String,
    pub text: String,
}

/// All of them, before and after.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AskedInstructions {
    pub old: String,
    pub new: String,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AskedModel {
    /// "coordinator" or "thread".
    pub role: String,
    /// [`crate::Agent::kind`].
    pub agent: String,
    /// `None`: what the agent uses by itself.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub value: Option<String>,
    /// As people read them.
    pub old: String,
    pub new: String,
}

impl AskedChange {
    /// The names of the keys a yes to it needs.
    pub fn keys(&self) -> &[String] {
        self.tool.as_ref().map_or(&[], |tool| &tool.keys)
    }

    /// All its words.
    pub(crate) fn texts(&self) -> impl Iterator<Item = &str> {
        let tool = self.tool.iter().flat_map(|it| {
            let names = [it.name.as_str(), &it.target];
            names.into_iter().chain(it.keys.iter().map(String::as_str))
        });
        let skill = self.skill.iter();
        let skill = skill.flat_map(|it| [it.name.as_str(), &it.summary, &it.text]);
        let instructions = self.instructions.iter();
        let instructions = instructions.flat_map(|it| [it.old.as_str(), &it.new]);
        let models = self.models.iter().flatten().flat_map(|it| {
            let value = it.value.as_deref().unwrap_or_default();
            [it.role.as_str(), &it.agent, value, &it.old, &it.new]
        });
        let all = tool.chain(skill).chain(instructions).chain(models);
        all.chain([self.project.as_str()])
    }
}

impl fmt::Debug for AskedChange {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("AskedChange")
    }
}
