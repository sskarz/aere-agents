//! What the person allowed one of their devices on this machine besides its projects: to see or use its screen, and a terminal. Either is as
//! good as sitting at the machine, so being connected never includes them: each is off until the person turns it on there, for that device,
//! and it can only be turned on there.

use serde::{Deserialize, Deserializer, Serialize};

use crate::{BytesKind, WorkHere, WorkRule};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum ScreenGrant {
    #[default]
    Off,
    Look,
    Control,
}

impl ScreenGrant {
    /// As it is on the line, and in what is signed.
    pub fn name(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Look => "look",
            Self::Control => "control",
        }
    }
}

/// One that a newer Aere may say is none that this one can hold to.
impl<'de> Deserialize<'de> for ScreenGrant {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Ok(match String::deserialize(deserializer)?.as_str() {
            "look" => Self::Look,
            "control" => Self::Control,
            _ => Self::Off,
        })
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Grants {
    pub screen: ScreenGrant,
    pub terminal: bool,
}

impl Grants {
    pub const NONE: Self = Self {
        screen: ScreenGrant::Off,
        terminal: false,
    };

    pub fn allows(self, kind: BytesKind) -> bool {
        match kind {
            BytesKind::Terminal => self.terminal,
            BytesKind::Screen => self.screen != ScreenGrant::Off,
            // Not one of these ([`GrantState::may_work`]).
            BytesKind::Ssh => false,
        }
    }

    pub fn has(self, ask: GrantAsk) -> bool {
        match ask {
            GrantAsk::Terminal => self.terminal,
            GrantAsk::Look => self.screen != ScreenGrant::Off,
            GrantAsk::Control => self.screen == ScreenGrant::Control,
        }
    }
}

/// What a device asks the person at that machine for: one thing, whatever else there is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum GrantAsk {
    Look,
    Control,
    Terminal,
}

impl GrantAsk {
    pub fn kind(self) -> BytesKind {
        match self {
            Self::Terminal => BytesKind::Terminal,
            Self::Look | Self::Control => BytesKind::Screen,
        }
    }
}

/// What that machine says of it to the device, at the start and whenever it changed.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GrantState {
    pub grants: Grants,
    /// What that machine can offer at all ([`BytesKind::name`]). One without a screen has none.
    pub offers: Vec<String>,
    /// The question is on that machine's screen now.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "known"
    )]
    pub asking: Option<GrantAsk>,
    /// The last one got a no.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "known"
    )]
    pub said_no: Option<GrantAsk>,
    /// Agents that work on that machine. `None`: an Aere that has no such thing, or this is a phone.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub work: Option<WorkHere>,
}

impl GrantState {
    /// Whether agents can work there at all. Whom it is asked of first is said by the rule.
    pub fn may_work(&self) -> bool {
        self.work
            .as_ref()
            .is_some_and(|work| work.rule != WorkRule::Never)
    }

    /// Whether a stream of this kind is worth opening.
    pub fn may_open(&self, kind: BytesKind) -> bool {
        match kind {
            BytesKind::Ssh => self.may_work(),
            _ => self.offers(kind) && self.grants.allows(kind),
        }
    }

    pub fn offers(&self, kind: BytesKind) -> bool {
        self.offers.iter().any(|name| name == kind.name())
    }
}

/// Something that only a newer Aere asks for is nothing here, and doesn't hide the rest.
fn known<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<GrantAsk>, D::Error> {
    Ok(
        match Option::<String>::deserialize(deserializer)?.as_deref() {
            Some("look") => Some(GrantAsk::Look),
            Some("control") => Some(GrantAsk::Control),
            Some("terminal") => Some(GrantAsk::Terminal),
            _ => None,
        },
    )
}
