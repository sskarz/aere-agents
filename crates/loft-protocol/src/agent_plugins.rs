// Changed for Aere Agents: new here.
//! What an agent has for all of its chats, whatever the folder: plugins, MCP
//! servers, skills and the rest, as its own settings say it. The person looks
//! after it in Settings ▸ Plugins & Skills, and in a project they turn off
//! what that project's chats don't need.

use crate::{HarnessId, ProjectId, is_false};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

/// What one agent leaves out of a chat, each by the name it goes by there.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct LeftOut {
    #[serde(skip_serializing_if = "BTreeSet::is_empty")]
    pub servers: BTreeSet<String>,
    /// "name@marketplace"
    #[serde(skip_serializing_if = "BTreeSet::is_empty")]
    pub plugins: BTreeSet<String>,
    /// Their names; for Codex the paths of their SKILL.md.
    #[serde(skip_serializing_if = "BTreeSet::is_empty")]
    pub skills: BTreeSet<String>,
    /// What a ChatGPT account connects, by its id.
    #[serde(skip_serializing_if = "BTreeSet::is_empty")]
    pub apps: BTreeSet<String>,
}

/// The same for several agents.
pub type LeftOutBy = BTreeMap<HarnessId, LeftOut>;

impl LeftOut {
    pub fn of_servers<S: Into<String>>(names: impl IntoIterator<Item = S>) -> Self {
        Self {
            servers: names.into_iter().map(Into::into).collect(),
            ..Self::default()
        }
    }

    pub fn of_plugins<S: Into<String>>(ids: impl IntoIterator<Item = S>) -> Self {
        Self {
            plugins: ids.into_iter().map(Into::into).collect(),
            ..Self::default()
        }
    }

    pub fn of_skills<S: Into<String>>(names: impl IntoIterator<Item = S>) -> Self {
        Self {
            skills: names.into_iter().map(Into::into).collect(),
            ..Self::default()
        }
    }

    pub fn of_apps<S: Into<String>>(ids: impl IntoIterator<Item = S>) -> Self {
        Self {
            apps: ids.into_iter().map(Into::into).collect(),
            ..Self::default()
        }
    }

    pub fn kinds(&self) -> [&BTreeSet<String>; 4] {
        [&self.servers, &self.plugins, &self.skills, &self.apps]
    }

    fn kinds_mut(&mut self) -> [&mut BTreeSet<String>; 4] {
        [
            &mut self.servers,
            &mut self.plugins,
            &mut self.skills,
            &mut self.apps,
        ]
    }

    pub fn is_empty(&self) -> bool {
        self.kinds().iter().all(|names| names.is_empty())
    }

    pub fn count(&self) -> usize {
        self.kinds().iter().map(|names| names.len()).sum()
    }

    pub fn names(&self) -> impl Iterator<Item = &String> {
        self.kinds().into_iter().flatten()
    }

    pub fn add(&mut self, other: &Self) {
        for (names, more) in self.kinds_mut().into_iter().zip(other.kinds()) {
            names.extend(more.iter().cloned());
        }
    }

    pub fn remove(&mut self, other: &Self) {
        for (names, less) in self.kinds_mut().into_iter().zip(other.kinds()) {
            names.retain(|name| !less.contains(name));
        }
    }

    /// Whether all of `other` is in it.
    pub fn contains(&self, other: &Self) -> bool {
        let mut pairs = self.kinds().into_iter().zip(other.kinds());
        pairs.all(|(names, less)| less.is_subset(names))
    }

    /// Whether any of `other` is in it.
    pub fn meets(&self, other: &Self) -> bool {
        let mut pairs = self.kinds().into_iter().zip(other.kinds());
        pairs.any(|(names, less)| !less.is_disjoint(names))
    }
}

/// A plugin that an agent has, as its own program lists it.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct AgentPlugin {
    /// What its agent calls it: "name@marketplace", or its name alone.
    pub id: String,
    pub slug: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub marketplace: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    /// As it is, or is about to be.
    pub is_on: bool,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub title: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub summary: String,
    /// Its files are here.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub folder: Option<String>,
    /// That is its marketplace's copy, not what the agent runs.
    #[serde(skip_serializing_if = "is_false")]
    pub is_marketplace_folder: bool,
    /// For `Request::PluginIcon`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub logo: Option<String>,
    /// Another version is to be had.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub update: Option<String>,
    /// One of its servers waits for the person to sign in.
    #[serde(skip_serializing_if = "is_false")]
    pub needs_sign_in: bool,
    /// Its marketplace has it, so a project can have it instead.
    #[serde(skip_serializing_if = "is_false")]
    pub can_move: bool,
}

/// Where a server that an agent has is from.
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ServerFrom {
    /// The person's own settings.
    #[default]
    Settings,
    /// Their account at the agent's maker.
    Account,
}

/// How a server answered when its agent last asked.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "is", rename_all = "snake_case")]
pub enum ServerState {
    /// Nobody asked, or its agent doesn't say.
    #[default]
    Unknown,
    Connected,
    NeedsSignIn,
    /// Why, in a sentence, if that was said.
    Failed {
        #[serde(default, skip_serializing_if = "String::is_empty")]
        why: String,
    },
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct AgentServer {
    pub name: String,
    /// The same as a person would write it.
    pub title: String,
    pub is_remote: bool,
    pub from: ServerFrom,
    pub state: ServerState,
    /// It is in the settings that Aere can change: it can be taken out.
    #[serde(skip_serializing_if = "is_false")]
    pub is_own: bool,
    /// As it is, or is about to be.
    pub is_on: bool,
    /// Its marketplace's picture, where a plugin there has its name.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub logo: Option<String>,
}

/// A skill in a folder of the person's that agents look into.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct AgentSkill {
    pub name: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub summary: String,
    pub folder: String,
    /// The other agents that read this very folder.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub shared_with: Vec<HarnessId>,
    /// `None`: its agent has no switch for it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub is_on: Option<bool>,
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "snake_case")]
pub enum ExtraKind {
    /// What a ChatGPT account connects, for Codex.
    App,
    Command,
    /// An agent of the person's that theirs can call.
    Helper,
    #[default]
    Instructions,
}

/// What else an agent has.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct AgentExtra {
    pub kind: ExtraKind,
    /// What tells it from the others of its kind.
    pub key: String,
    pub name: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub line: String,
    /// `None`: there is no switch for it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub is_on: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub file: Option<String>,
}

/// One of the things that an agent has.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum AgentItem {
    Plugin {
        id: String,
    },
    Server {
        name: String,
    },
    /// By its folder: two may have one name.
    Skill {
        folder: String,
    },
    App {
        id: String,
    },
    /// A command, or a helper agent.
    File {
        path: String,
    },
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "is", rename_all = "snake_case")]
pub enum AgentPhase {
    /// Nobody looked at it yet.
    #[default]
    Idle,
    Loading,
    Ready,
    /// Its program isn't on this computer.
    Missing,
    /// The person doesn't have Aere use it.
    Off,
    /// It couldn't be read, and why.
    Failed {
        why: String,
    },
}

/// What is being done to one of an agent's things.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "is", rename_all = "snake_case")]
pub enum AgentBusy {
    Updating {
        item: AgentItem,
    },
    Removing {
        item: AgentItem,
    },
    /// A plugin that isn't there yet, by the marketplace's card or npm's
    /// name.
    Adding {
        id: String,
    },
}

/// Everything one agent has, as far as it was read.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AgentHas {
    pub agent: HarnessId,
    #[serde(default)]
    pub phase: AgentPhase,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub plugins: Vec<AgentPlugin>,
    /// None of a plugin's own.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub servers: Vec<AgentServer>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub skills: Vec<AgentSkill>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub extras: Vec<AgentExtra>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub busy: Vec<AgentBusy>,
    /// The ones whose sign-in waits in the person's browser.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub signing_in: Vec<AgentItem>,
    /// What of it a project's chats can go without.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub parts: Vec<(AgentItem, LeftOut)>,
}

impl AgentHas {
    /// One that wasn't looked at yet.
    pub fn of(agent: HarnessId) -> Self {
        Self {
            agent,
            phase: AgentPhase::Idle,
            plugins: Vec::new(),
            servers: Vec::new(),
            skills: Vec::new(),
            extras: Vec::new(),
            busy: Vec::new(),
            signing_in: Vec::new(),
            parts: Vec::new(),
        }
    }

    /// What `item` is to be left out as, in a project. `None`: its agent has
    /// it in every chat.
    pub fn part(&self, item: &AgentItem) -> Option<&LeftOut> {
        let part = self.parts.iter().find(|(of, _)| of == item)?;
        Some(&part.1)
    }
}

/// What the person does with it. Nothing else ever changes an agent's
/// settings.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "do", rename_all = "snake_case")]
pub enum AgentChange {
    Turn {
        item: AgentItem,
        is_on: bool,
    },
    /// OpenCode's newer version of a plugin, which npm has.
    Update {
        id: String,
    },
    /// The plugin that the person looks at, or its newer version.
    AddLooked {
        /// `Request::OpenAgentPlugin`'s.
        look: String,
        /// `AgentUse::seen`: what they were shown.
        seen: u64,
    },
    /// What has a file of its own goes to the trash; the rest is taken out.
    Remove {
        item: AgentItem,
    },
    /// What went to the trash, back to where it was.
    PutBack {
        trashed: String,
    },
    /// The person's own server: its name, then its command or address.
    AddServer {
        name: String,
        target: String,
    },
    /// A folder with a SKILL.md, or such a file.
    AddSkill {
        path: String,
    },
    /// Its own marketplaces have another repository: "owner/name".
    AddMarketplace {
        repo: String,
    },
    /// A plugin of OpenCode's, by its name on npm.
    AddPackage {
        id: String,
    },
    /// Antigravity takes over what Claude Code has, all at once. When some of
    /// it does more by itself than the person said yes to in `knows`, nothing
    /// comes yet, and `AgentChanged::asks` has all that does.
    BringOver {
        #[serde(default)]
        knows: Vec<AgentBrings>,
    },
    /// The folder of the person's own programs that OpenCode runs, made if
    /// there is none.
    OwnFolder,
    /// Only one project's chats have it from now on.
    MoveTo {
        item: AgentItem,
        project_id: ProjectId,
    },
}

/// A plugin that runs or reaches something by itself.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct AgentBrings {
    pub name: String,
    /// In a few words. `None`: Aere can't tell.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub runs: Option<String>,
    /// Another one when it does something else.
    #[serde(default)]
    pub seen: String,
}

/// What came of an [`AgentChange`].
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct AgentChanged {
    /// What [`AgentChange::BringOver`] would bring that does something by
    /// itself. Nothing came.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub asks: Vec<AgentBrings>,
    /// How many it brought over.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub count: Option<u32>,
    /// For [`AgentChange::PutBack`].
    #[serde(skip_serializing_if = "Option::is_none")]
    pub trashed: Option<String>,
    /// Where [`AgentChange::OwnFolder`] is.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub folder: Option<String>,
    /// A sentence to be said of it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub said: Option<String>,
}

/// Whether an agent is read again when the person looks at what it has.
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum AgentRead {
    /// No: only what is known.
    #[default]
    No,
    /// If that was a while ago. It is one thing among others here, so its
    /// servers aren't started to ask how they are.
    Lately,
    /// If it never was.
    Once,
    Again,
}

/// A plugin that the person looks at.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "at", rename_all = "snake_case")]
pub enum AgentPluginAt {
    /// Its card in the marketplace. `agent`: whose, for the words of that
    /// one.
    Card {
        id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        agent: Option<HarnessId>,
    },
    /// One that an agent has.
    Own { agent: HarnessId, id: String },
}

/// What is known of a plugin's files for one agent.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "is", rename_all = "snake_case")]
pub enum AgentInside {
    #[default]
    Loading,
    Ready,
    Failed {
        why: String,
    },
}

/// What one agent can do with a plugin.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AgentUse {
    pub agent: HarnessId,
    pub phase: AgentPhase,
    /// As the agent has it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plugin: Option<String>,
    #[serde(default)]
    pub is_on: bool,
    #[serde(default)]
    pub has_update: bool,
    /// Its marketplace has it for this agent.
    #[serde(default)]
    pub is_offered: bool,
    /// It is being added, or its newer version is.
    #[serde(default)]
    pub is_busy: bool,
    /// `None`: there is nothing to look at.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub inside: Option<AgentInside>,
    /// Which files [`Self::inside`] is about.
    #[serde(default)]
    pub seen: u64,
}

/// What is in a plugin, from its files.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct AgentPluginHas {
    /// The agents whose files say so.
    pub agents: Vec<HarnessId>,
    /// "Tools, 4 skills, and 6 commands"
    pub brings: String,
    pub places: String,
    /// "Also starts maps and search"
    #[serde(skip_serializing_if = "Option::is_none")]
    pub others: Option<String>,
    /// "Uses slack from ChatGPT"
    #[serde(skip_serializing_if = "Option::is_none")]
    pub apps: Option<String>,
    /// What the person will be asked for.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub needs: Vec<String>,
    /// "when a chat starts": it runs something by itself.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub times: Option<String>,
    /// All of that, a line each.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub runs: Vec<String>,
}

/// The page of one plugin, for every agent there is.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct AgentPluginPage {
    pub name: String,
    pub description: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub logo: Option<String>,
    /// "By X · Claude Code"
    pub from: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub page: Option<String>,
    pub uses: Vec<AgentUse>,
    pub inside: Vec<AgentPluginHas>,
}

/// A plugin of OpenCode's on npm.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct AgentPackage {
    /// What OpenCode is to add: the name, and the version if one was typed.
    pub id: String,
    pub name: String,
    pub version: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub summary: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub maker: Option<String>,
}
