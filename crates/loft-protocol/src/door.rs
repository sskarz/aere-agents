// Added for Aere Agents.
//! The door: where the person's iPhone and their other machines come in (`crates/aere-door`), as the page for it shows it.

use serde::{Deserialize, Serialize};

/// Everything about it, sent again whenever something changed ([`crate::Topic::Door`]).
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct DoorStatus {
    /// Devices that were allowed may come in.
    pub is_sharing: bool,
    /// The page is open somewhere, so one that is new may ask.
    pub is_looking: bool,
    /// Where it listens on the network. `None`: it doesn't.
    pub port: Option<u16>,
    /// While the page is open: the text of the code that a phone scans. No secret, it only says where to knock.
    pub invite: Option<String>,
    pub devices: Vec<DoorDevice>,
    /// The person has to answer it ([`crate::Request::DoorAnswer`]).
    pub asking: Option<DoorAsking>,
    /// So many tried to come in, or were sent away, that no new one may ask until then (seconds since 1970). It may be over already.
    pub full_until: Option<i64>,
    /// Why it doesn't work, for the person.
    pub problem: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DoorDevice {
    /// Its public key.
    pub id: String,
    pub name: String,
    pub is_phone: bool,
    /// Seconds since 1970.
    pub allowed_at: i64,
    pub last_seen: i64,
    /// It is in now.
    pub is_here: bool,
}

/// A device that wants to come in for the first time.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DoorAsking {
    pub name: String,
    pub is_phone: bool,
    /// Six digits. The person compares them with those on the device.
    pub code: String,
    /// The page wasn't open, so they may not expect it: what Tailscale calls the machine.
    pub unasked_from: Option<String>,
    /// It has the person's own login on this computer already. That may be a program that got hold of it.
    #[serde(default)]
    pub is_over_ssh: bool,
}
