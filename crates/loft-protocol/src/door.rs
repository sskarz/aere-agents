// Added for Aere Agents.
//! The door: where the person's iPhone and their other machines come in (`crates/aere-door`), as the page for it shows it.

use serde::{Deserialize, Serialize};

/// Everything about it, sent again whenever something changed ([`crate::Topic::Door`]).
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct DoorStatus {
    /// What the others see of this computer: its name, and its kind as in [`DoorMachine::kind`].
    pub name: String,
    pub kind: String,
    /// Devices that were allowed may come in.
    pub is_sharing: bool,
    /// There is one that may, at any time.
    pub lets_in: bool,
    /// The page is open somewhere, so one that is new may ask.
    pub is_looking: bool,
    /// Where it listens on the network. `None`: it doesn't.
    pub port: Option<u16>,
    /// The person's other machines find it also while nobody has the page open.
    pub is_answering: bool,
    /// While the page is open: this computer is on no network.
    pub is_offline: bool,
    /// While the page is open: the text of the code that a phone scans. No secret, it only says where to knock.
    pub invite: Option<String>,
    pub devices: Vec<DoorDevice>,
    /// The person has to answer it ([`crate::Request::DoorAnswer`]).
    pub asking: Option<DoorAsking>,
    /// The same, for one that is connected already and wants a terminal or the screen here ([`crate::Request::DoorWish`], [`crate::Request::DoorScreenWish`]).
    pub wish: Option<DoorWish>,
    /// Active screen shares on this computer right now, for the red border and pill overlay.
    #[serde(default)]
    pub screen_shares: Vec<DoorScreenShare>,
    /// Whether this computer offers screen sharing at all.
    #[serde(default)]
    pub screen_offered: bool,
    /// Whether the OS allows capturing the screen here.
    #[serde(default)]
    pub screen_allowed: bool,
    /// Whether the OS allows remote pointer/key control here (`AXIsProcessTrusted` on macOS).
    #[serde(default)]
    pub control_allowed: bool,
    /// So many tried to come in, or were sent away, that no new one may ask until then (seconds since 1970). It may be over already.
    pub full_until: Option<i64>,
    /// Why it doesn't work, for the person.
    pub problem: Option<String>,
    /// While the page is open: the machines that could be connected.
    pub found: Vec<DoorFound>,
    /// The one that the person is connecting ([`crate::Request::DoorConnect`]).
    pub connecting: Option<DoorConnecting>,
}

impl DoorStatus {
    /// A yes to a new machine turns sharing on, and with it these come in again that were allowed before. The page says so next to Connect
    /// and Allow, before they are pressed.
    pub fn let_in_by_a_yes(&self) -> &[DoorDevice] {
        if self.is_sharing { &[] } else { &self.devices }
    }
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
    /// The person allowed it a terminal here ([`crate::Request::DoorGrant`]).
    #[serde(default)]
    pub may_use_terminal: bool,
    /// It has one open now.
    #[serde(default)]
    pub uses_terminal: bool,
    /// What the person allowed it for this computer's screen ([`crate::Request::DoorScreenGrant`]).
    #[serde(default)]
    pub screen_grant: DoorScreenGrant,
    /// It is viewing this computer's screen right now.
    #[serde(default)]
    pub views_screen: bool,
    /// When it used one last, in seconds since 1970.
    #[serde(default)]
    pub used_at: Option<i64>,
    /// What it called itself when it was let in, where that was something else.
    #[serde(default)]
    pub old_name: Option<String>,
    /// This computer opens it too. A phone has nothing to open.
    #[serde(default)]
    pub machine: Option<DoorMachine>,
}

/// A machine that this one opens, as far as that goes. There is a line to it while somebody follows the door.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DoorMachine {
    /// "macMini", "linux" and so on, for its picture.
    pub kind: String,
    pub state: DoorMachineState,
    /// Why it is away, for the person.
    pub problem: Option<String>,
    /// The names of its projects, as it last said.
    pub projects: Vec<String>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum DoorMachineState {
    /// Nobody needed it until now.
    Off,
    Reaching,
    On,
    Away,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DoorFound {
    /// For [`crate::Request::DoorConnect`]. `None`: Aere doesn't answer there, so its page has to be opened first.
    pub sign: Option<String>,
    pub name: String,
    pub kind: String,
    /// On Tailscale: what SSH may reach it by ([`crate::Request::DoorConnectSsh`]).
    #[serde(default)]
    pub address: Option<String>,
    /// It answers over Tailscale, and not on this network.
    #[serde(default)]
    pub is_over_tailscale: bool,
    /// `None`: it is new.
    #[serde(default)]
    pub before: Option<DoorBefore>,
}

/// How it stands with a machine that was found and was connected before.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum DoorBefore {
    /// It lets this one in no more.
    Ended,
    /// Only one of the two opens the other.
    OneWay,
}

/// The machine that is being connected from here.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DoorConnecting {
    pub name: String,
    pub kind: String,
    /// Six digits, once it asks its person. The person compares them with those there ([`crate::Request::DoorConfirm`]).
    pub code: Option<String>,
    /// Allow was pressed here: it waits for the person there.
    pub has_said_yes: bool,
    /// By its address: only this computer opens the other then, so nobody has to press Allow here.
    #[serde(default)]
    pub is_over_ssh: bool,
    /// It is over, and this is why.
    pub problem: Option<String>,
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

/// What a device may do with this computer's screen.
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum DoorScreenGrant {
    #[default]
    Off,
    Look,
    Control,
}

/// What a device asked for in [`DoorWish`].
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum DoorWishKind {
    #[default]
    Terminal,
    Look,
    Control,
}

/// One device currently viewing this computer's screen.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DoorScreenShare {
    /// [`DoorDevice::id`]
    pub device: String,
    pub name: String,
    pub display: i64,
    #[serde(default)]
    pub is_controlled: bool,
}

/// A device that the person let in before wants a terminal or the screen on this computer.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DoorWish {
    /// [`DoorDevice::id`]
    pub device: String,
    pub name: String,
    /// [`DoorDevice::old_name`]
    pub old_name: Option<String>,
    pub is_phone: bool,
    #[serde(default)]
    pub kind: DoorWishKind,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_yes_with_sharing_off_lets_in_those_of_before() {
        let phone = DoorDevice {
            id: "a key".into(),
            name: "Phone".into(),
            is_phone: true,
            allowed_at: 0,
            last_seen: 0,
            is_here: false,
            may_use_terminal: false,
            uses_terminal: false,
            screen_grant: DoorScreenGrant::Off,
            views_screen: false,
            used_at: None,
            old_name: None,
            machine: None,
        };
        let mut status = DoorStatus {
            devices: vec![phone.clone()],
            ..DoorStatus::default()
        };
        assert_eq!(status.let_in_by_a_yes(), [phone]);
        status.is_sharing = true;
        assert!(status.let_in_by_a_yes().is_empty());
    }
}
