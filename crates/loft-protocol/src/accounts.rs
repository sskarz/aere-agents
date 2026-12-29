// Changed for Aere Agents: new here.
//! What Settings ▸ Agents shows of accounts and of the person's own keys.
//! A key travels one way: from the app to the engine. No answer holds one.

use crate::SecretString;
use serde::{Deserialize, Serialize};

/// An account an agent is signed in to, as its own program says it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentAccount {
    /// To sign it out (`AgentAction::SignOut`). It opens nothing.
    pub id: String,
    /// Whose service it is: `OpenAI`.
    pub name: String,
    /// Whose account it is, where the agent knows.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    pub state: AccountState,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AccountState {
    SignedIn,
    /// It has to be signed in again.
    Ended,
    SignedOut,
    /// The agent uses a key instead.
    Key,
    /// Something of the person's own that isn't changed here.
    Other,
}

/// A way to sign in, where an agent has several to pick from.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SignInWay {
    /// For `AgentAction::Pick`.
    pub id: String,
    /// What its button says.
    pub label: String,
    /// It is signed in to already.
    #[serde(default, skip_serializing_if = "crate::is_false")]
    pub is_done: bool,
    /// The one that Return takes.
    #[serde(default, skip_serializing_if = "crate::is_false")]
    pub is_first: bool,
}

/// A service whose models the person pays for with a key of their own, or
/// that runs on a computer of theirs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum KeyService {
    #[serde(rename = "openrouter")]
    OpenRouter,
    Anthropic,
    #[serde(rename = "openai")]
    OpenAi,
    Gemini,
    /// A server of the person's: there is one.
    Local,
}

/// What runs at the address of [`KeyService::Local`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LocalServer {
    Ollama,
    LmStudio,
    /// Any other that speaks as OpenAI's does.
    Other,
}

/// What came of looking whether it works.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "is", content = "count", rename_all = "snake_case")]
pub enum KeyCheck {
    /// Nobody looked.
    Unknown,
    Works,
    /// A server of the person's answers, with so many models.
    Models(u32),
    Refused,
    NotRunning,
    /// It couldn't be told.
    Problem,
}

/// One that is kept.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServiceKey {
    pub service: KeyService,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub server: Option<LocalServer>,
    /// `sk-ant-…a1b2`, or the address.
    pub shown: String,
    /// It came from the service's own page, not out of the clipboard.
    #[serde(default, skip_serializing_if = "crate::is_false")]
    pub is_connected: bool,
    /// The server is asked with a key.
    #[serde(default, skip_serializing_if = "crate::is_false")]
    pub has_key: bool,
    pub check: KeyCheck,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServiceKeys {
    pub kept: Vec<ServiceKey>,
    /// The servers that answer on this computer now.
    pub found: Vec<LocalServer>,
}

/// What `Request::ChangeKeys` asks for.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "do", rename_all = "snake_case")]
pub enum KeyChange {
    /// Keep a key once its service took it.
    Key {
        service: KeyService,
        key: SecretString,
        /// Also if the service couldn't be asked.
        #[serde(default)]
        anyway: bool,
    },
    /// Keep the address of a server, once it answered.
    Address {
        server: LocalServer,
        address: String,
        /// `None`: the one that is kept, if the server is the same.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        key: Option<SecretString>,
        #[serde(default)]
        anyway: bool,
    },
    /// Have OpenRouter make a key in the browser. Answers with the page to
    /// open; [`KeyChange::Connected`] says how it went.
    Connect,
    /// Answered once the person is done on that page.
    Connected,
    /// Stop waiting for them.
    Cancel,
    /// Look again whether it works.
    Check {
        service: KeyService,
    },
    Remove {
        service: KeyService,
    },
}

/// The answer to it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "is", rename_all = "snake_case")]
pub enum KeyAnswer {
    Done {
        keys: ServiceKeys,
    },
    /// The page to open.
    Page {
        page: String,
    },
    /// Nothing was kept.
    Not {
        why: String,
        /// It couldn't be told: the person may keep it all the same.
        #[serde(default)]
        may_anyway: bool,
    },
}
