// Added for Aere Agents.
//! Signing an agent in again from the phone, when its sign-in on that machine ended and nobody is there. The agent signs in there, as it
//! always does. The phone only opens the page that the agent names and hands a code over, in one direction or the other: the sign-in
//! itself never travels.

use std::fmt;

use serde::{Deserialize, Serialize};

use crate::{Id, prefix};

/// An agent whose person can sign it in again from a phone.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SignInOffer {
    /// [`crate::Agent::kind`].
    pub agent: String,
    pub name: String,
    /// It is still signed in, and won't be from then on, in seconds since 1970. `None`: it is signed out.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ends_at: Option<f64>,
}

/// What the phone's person does.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SignInAsk {
    /// `agent`: one of [`crate::Projects::sign_ins`].
    Start {
        agent: String,
    },
    /// One of [`SignInStep::Choose`].
    Pick {
        #[serde(rename = "_0")]
        way: String,
    },
    /// What the page gave them.
    Code {
        #[serde(rename = "_0")]
        code: String,
    },
    Stop {},
}

impl SignInAsk {
    /// Longer than any of the agents' codes.
    pub const MAX_CODE_CHARACTERS: usize = 4_096;

    pub(crate) fn is_within_limits(&self) -> bool {
        match self {
            Self::Code { code } => {
                prefix(code, Self::MAX_CODE_CHARACTERS).len() == code.len()
                    && !code.contains(['\n', '\r'])
            }
            _ => true,
        }
    }
}

/// (A code is nobody else's.)
impl fmt::Debug for SignInAsk {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        crate::only_its_name(self, f)
    }
}

/// How far one sign-in is.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SignIn {
    /// Made by the phone.
    pub run: Id,
    /// [`crate::Agent::kind`].
    pub agent: String,
    pub step: SignInStep,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SignInStep {
    /// That machine asks the agent.
    Starting {},
    /// The agent has accounts with several companies.
    Choose {
        #[serde(rename = "_0")]
        ways: Vec<SignInChoice>,
    },
    /// The person's turn, on the agent's own page.
    Page {
        #[serde(rename = "_0")]
        page: SignInPage,
    },
    /// The agent looks at the code, or Aere at the account.
    Checking {},
    /// `account`: whose it is, where the agent says so.
    Done {
        #[serde(skip_serializing_if = "Option::is_none")]
        account: Option<String>,
    },
    /// It was another account than that machine had, and was signed out again. `was`: shortened, "sa…@example.com".
    OtherAccount {
        #[serde(skip_serializing_if = "Option::is_none")]
        was: Option<String>,
        now: String,
    },
    Failed {
        #[serde(rename = "_0")]
        why: String,
    },
}

impl SignInStep {
    /// Nothing comes after it.
    pub fn is_over(&self) -> bool {
        matches!(
            self,
            Self::Done { .. } | Self::OtherAccount { .. } | Self::Failed { .. }
        )
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SignInChoice {
    pub id: String,
    pub name: String,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SignInPage {
    /// The phone opens it only if it knows the page as that agent's.
    pub address: String,
    /// To be typed in there.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub code: Option<String>,
    /// The page gives a code, which that machine waits for.
    pub takes_code: bool,
    /// What the agent said about the last code.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub said: Option<String>,
}

impl fmt::Debug for SignIn {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: ", prefix(&self.agent, 40).escape_debug())?;
        crate::only_its_name(&self.step, f)
    }
}
