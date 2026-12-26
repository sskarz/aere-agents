use std::ops::RangeInclusive;

use serde::{Deserialize, Serialize};

/// The port Aere listens on, and the ones after it where another program has it.
pub const PORTS: RangeInclusive<u16> = 47_370..=47_373;
pub const MAX_ADDRESSES: usize = 8;

/// Where a machine is to be found without SSH.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Route {
    /// Its names and addresses, on its own network and with Tailscale. Another machine said them: check them before use.
    pub addresses: Vec<String>,
    pub port: u16,
}

/// What a machine says of itself to one it knows.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct About {
    /// "macBook", "macMini", "macStudio", "iMac", "macPro", "linux", "phone", "mac". Today's apps draw one they don't know as a Mac.
    pub kind: String,
    /// `None`: it can't be reached directly now.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub route: Option<Route>,
}

/// What a machine says to whoever asks while its page for connecting is open.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Nearby {
    pub name: String,
    pub kind: String,
    /// A short mark of its key: enough to see that it is one that is connected already.
    pub sign: String,
    /// Its numbers on the person's Tailscale network. Empty: Tailscale is off there. `None`: an Aere that doesn't say.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub addresses: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub port: Option<u16>,
}

/// What two machines say on a direct line before one knows the other.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum DirectWord {
    WhoAreYou {},
    /// `None`: its page isn't open, so it doesn't say.
    Me {
        #[serde(rename = "_0", skip_serializing_if = "Option::is_none")]
        nearby: Option<Nearby>,
    },
    /// Is the machine with this sign here? Another one may have its address now.
    AreYou {
        sign: String,
    },
    /// Its word for that, signed for this very line. `None`: it is another one.
    ItsMe {
        #[serde(skip_serializing_if = "Option::is_none")]
        proof: Option<String>,
    },
    /// The person there pressed Connect. Without it nobody is asked.
    Connects {},
}
