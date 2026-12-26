use std::fmt;

use serde::{Deserialize, Serialize};

/// The first lines on a connection: both sides prove their keys, and a device the host doesn't know waits until the person allows
/// it there. What is signed, and how the digits come about, is in the crate `aere-secure`.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Greeting {
    /// `sealed`: the hash of the bytes that `Prove` shows. `kind`: a [`DeviceKind`], since version 2.
    Hello {
        version: i64,
        oldest: i64,
        device: String,
        name: String,
        sealed: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        kind: Option<String>,
    },
    Challenge {
        version: i64,
        host: String,
        name: String,
        nonce: String,
        signature: String,
    },
    Prove {
        signature: String,
        nonce: String,
    },
    Waiting {
        code: String,
    },
    /// `app`: the host's Aere version.
    Welcome {
        app: String,
    },
    Refused {
        #[serde(rename = "_0")]
        why: Refusal,
    },
}

impl fmt::Debug for Greeting {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        crate::only_its_name(self, f)
    }
}

/// What a device that connects is. A phone may do less.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum DeviceKind {
    /// A Mac, or another computer with the app.
    Mac,
    Phone,
}

impl DeviceKind {
    /// What a device calls itself. One this Aere doesn't know may do as little as a phone.
    pub fn from_said(said: Option<&str>) -> Self {
        match said {
            None | Some("mac") => Self::Mac,
            Some(_) => Self::Phone,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Refusal {
    /// The person pressed Don't Allow there, or nobody answered.
    Denied,
    /// It asked again too soon after a Don't Allow, or another device is being asked about.
    TryLater,
    /// Sharing with other devices is off there.
    SharingOff,
    /// The two have no version of this in common: the host's is older / the device's is older.
    HostIsOlder,
    DeviceIsOlder,
    /// Aere isn't open there, or its agents are switched off.
    NotOpen,
    /// A chat's own agent on the host tried to connect.
    NotForAgents,
    /// The signature or the order of messages was wrong.
    WrongProof,
    /// (Direct connection) It doesn't know the device, and its page for connecting isn't open, so nobody is asked.
    NotLooking,
    /// (Direct connection) Nobody answered the question there in time.
    Unanswered,
}
