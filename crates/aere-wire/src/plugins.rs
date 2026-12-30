// Added for Aere Agents.
//! What each agent on that machine has for all of its chats, for a phone: its plugins, MCP servers, skills and the rest. A phone switches,
//! updates and removes. What brings something new onto that machine, a sign-in and a key stay there.

use serde::{Deserialize, Serialize};

use crate::{Bytes, prefix};

/// One agent's.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Plugins {
    /// [`crate::Agent::kind`].
    pub agent: String,
    /// It is being read for the first time.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub is_loading: Option<bool>,
    /// Why there is nothing to show.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub problem: Option<String>,
    pub items: Vec<PluginItem>,
}

impl Plugins {
    /// More than anybody has. The rest is left out.
    pub const MAX: usize = 2_000;
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginItem {
    pub id: String,
    pub group: KitGroup,
    pub name: String,
    /// What it is, or why it doesn't work.
    pub line: String,
    pub picture: KitPicture,
    /// `None`: the agent has no switch for it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub is_on: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub is_problem: Option<bool>,
    /// Something is being done with it there.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub is_busy: Option<bool>,
    /// The newer version there is.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub newer: Option<String>,
    /// Done at that machine.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub needs_sign_in: Option<bool>,
    /// `None`: it can't be taken away.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub removal: Option<Removal>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Removal {
    /// Its files go to that machine's trash. Else it is only gone from the agent's settings.
    pub is_to_trash: bool,
    /// Other agents that have the same one, by name: they lose it too.
    pub others: Vec<String>,
}

/// The heading something stands under. One that isn't known is among the plugins.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum KitGroup {
    Skill,
    Helper,
    #[serde(other)]
    Plugin,
}

/// What stands before a name.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct KitPicture {
    /// [`crate::Event::KitPicture`] has it, before or after. `None`: there is none.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub key: Option<String>,
    /// Without one, and until it is there.
    pub drawing: KitDrawing,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum KitDrawing {
    Plug,
    Skill,
    Command,
    Helper,
    /// The first letter of its name.
    #[serde(other)]
    Letter,
}

impl From<KitDrawing> for KitPicture {
    fn from(drawing: KitDrawing) -> Self {
        Self { key: None, drawing }
    }
}

/// A small PNG.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SmallPicture {
    pub png: Bytes,
    /// It has a ground of its own, out to its edges. The others stand on a white tile.
    pub is_whole: bool,
}

/// What the person does with one of them from a phone.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum PluginChange {
    Turn {
        on: bool,
    },
    /// To [`PluginItem::newer`]. `knows`: what the person was told that the new version runs, as that machine said it
    /// ([`PluginChange::asks`]).
    Update {
        to: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        knows: Option<String>,
    },
    Remove {},
}

impl PluginChange {
    /// How that machine answers an update that the person has to be asked about first: this, and what the new version does by itself that
    /// the one that is there doesn't. The phone knows it by these words: never change them.
    pub const ASKING: &str = "The new version does more by itself.\n";
    const MAX_VERSION: usize = 200;
    const MAX_KNOWS: usize = 100_000;

    pub fn asks(what: &str) -> String {
        format!("{}{what}", Self::ASKING)
    }

    pub(crate) fn is_within_limits(&self) -> bool {
        let is_short = |text: &str, most| prefix(text, most).len() == text.len();
        match self {
            Self::Update { to, knows } => {
                let knows = knows.as_deref().unwrap_or_default();
                is_short(to, Self::MAX_VERSION) && is_short(knows, Self::MAX_KNOWS)
            }
            Self::Turn { .. } | Self::Remove {} => true,
        }
    }
}

impl std::fmt::Debug for PluginChange {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        crate::only_its_name(self, f)
    }
}
