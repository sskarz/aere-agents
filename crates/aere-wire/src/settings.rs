//! How the agents on a machine work, as its Settings say it, for the phone that shows and changes it. Models and modes are the agents'
//! own. Only where `takes_settings` is said ([`crate::Projects`]).

use std::fmt;

use serde::{Deserialize, Serialize};

use crate::{PickOption, prefix};

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentSettings {
    pub agents: Vec<AgentSetting>,
    /// Projects may answer each other without asking the person.
    pub answers_projects: bool,
}

/// One agent, as its new chats begin at that machine.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentSetting {
    /// [`crate::Agent::kind`].
    pub kind: String,
    pub name: String,
    /// Its model, thinking and mode. Empty: it hasn't said there yet what it offers.
    pub options: Vec<PickOption>,
    /// The mode is left to the agent's own settings.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub keeps_own_mode: Option<bool>,
    /// The person's own keys it gets there. `None`: it can't have any, or that machine doesn't know yet.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub keys: Option<Keys>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SettingChange {
    /// How new chats with `agent` begin: the id of an option and one of its choices. `value` `None`, only of the mode: as the agent's
    /// own settings say. `is_sure`: as in [`crate::ChatSetup`].
    Usual {
        agent: String,
        option: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        value: Option<String>,
        #[serde(rename = "isSure", skip_serializing_if = "Option::is_none")]
        is_sure: Option<bool>,
    },
    AnswersProjects {
        #[serde(rename = "_0")]
        on: bool,
    },
}

/// The keys an agent there gets from its person. Never one of them itself: only what that machine's own Settings show of it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Keys {
    pub services: Vec<KeyService>,
    /// Whose they are, where there are several profiles there.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub profile: Option<String>,
    /// The agent is signed in with it: its chats are paid by that key, not by its account. Otherwise it is one service more for it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub is_sign_in: Option<bool>,
}

/// A service an agent can use, with a key or an address of the person's.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct KeyService {
    pub id: String,
    pub name: String,
    /// "sk-ant-…4f2a", or the address. `None`: there is none, one can be added.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub shown: Option<String>,
    /// The last time that machine tried it, it didn't work: why, in two or three words.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub problem: Option<String>,
    /// The person's own server: an address, and a key only if it wants one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub is_address: Option<bool>,
    /// It was connected on that machine in another way, and is changed there. It can be removed from here.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub is_only_there: Option<bool>,
    /// The account the agent is signed out of once it has a key: "ChatGPT".
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ends_sign_in: Option<String>,
}

/// A key goes over the line and into that machine's own keeping. It is written down nowhere else, and no app gets one back.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum KeyChange {
    /// Kept once that machine tried it. `service`: [`KeyService::id`]. `address`: only for one that `is_address`. `is_sure`: although it
    /// couldn't be tried ([`KeyAnswer::may_insist`]).
    Put {
        agent: String,
        service: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        key: Option<OwnKey>,
        #[serde(skip_serializing_if = "Option::is_none")]
        address: Option<String>,
        #[serde(rename = "isSure", skip_serializing_if = "Option::is_none")]
        is_sure: Option<bool>,
    },
    Remove {
        agent: String,
        service: String,
    },
}

impl KeyChange {
    /// A machine says itself how long a key may be. This is more than any of them takes.
    const MAX_BYTES: usize = 4 * 1024;

    pub(crate) fn is_within_limits(&self) -> bool {
        let short = |text: &str| text.len() <= Self::MAX_BYTES;
        match self {
            Self::Put {
                agent,
                service,
                key,
                address,
                ..
            } => {
                short(agent)
                    && short(service)
                    && key.as_ref().is_none_or(|key| short(key.expose()))
                    && address.as_deref().is_none_or(short)
            }
            Self::Remove { agent, service } => short(agent) && short(service),
        }
    }
}

/// (An address may have a password in it.)
impl fmt::Debug for KeyChange {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (what, agent, service) = match self {
            Self::Put { agent, service, .. } => ("put", agent, service),
            Self::Remove { agent, service } => ("remove", agent, service),
        };
        let short = |text| prefix(text, 40).escape_debug();
        write!(f, "{what}({}, {}, hidden)", short(agent), short(service))
    }
}

/// One of the person's own keys, on its way in. It is never shown, and its bytes are overwritten when it goes.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct OwnKey(String);

impl OwnKey {
    pub fn new(key: impl Into<String>) -> Self {
        Self(key.into())
    }

    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for OwnKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("hidden")
    }
}

impl Drop for OwnKey {
    fn drop(&mut self) {
        let mut bytes = std::mem::take(&mut self.0).into_bytes();
        bytes.fill(0);
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct KeyAnswer {
    /// `None`: done.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub problem: Option<String>,
    /// That machine couldn't find out whether it works. It is kept all the same if the person wants it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub may_insist: Option<bool>,
}
