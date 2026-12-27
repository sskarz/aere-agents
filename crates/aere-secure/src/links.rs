use std::collections::BTreeSet;
use std::time::Duration;

use aere_wire::{MAX_ADDRESSES, Route};
use base64::Engine as _;
use base64::alphabet::URL_SAFE;
use base64::engine::{DecodePaddingMode, GeneralPurpose, GeneralPurposeConfig};
use serde::{Deserialize, Serialize};
use zeroize::{Zeroize as _, Zeroizing};

use crate::identity::{is_id, is_sign, read_32};
use crate::names::clean_name;
use crate::ssh::{SshKey, clean_public_line};

/// How long the key in a [`SetupLink`] works.
pub const LINK_LIFETIME: Duration = Duration::from_secs(10 * 60);
/// The two machines' clocks differ. The host's own decides.
const LATE: f64 = 60.0;
const MAX_LINK_CHARACTERS: usize = 8_000;

/// Base64 with nothing in it that a chat app or an address takes for something else.
const LINK_TEXT: GeneralPurpose = GeneralPurpose::new(
    &URL_SAFE,
    GeneralPurposeConfig::new()
        .with_encode_padding(false)
        .with_decode_padding_mode(DecodePaddingMode::Indifferent),
);

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum LinkProblem {
    #[error("not a link of Aere's, or only a part of one")]
    Unreadable,
    #[error("the link is too old")]
    Expired,
    #[error("made by a newer Aere")]
    Newer,
}

/// What a machine's page shows as a code, for a device that can't see it on the network: "aere-mac:…". Nothing in it is a secret and it
/// lets nobody in. It only says where to knock; both people still compare the digits.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Invite {
    /// [`crate::sign_of`] its key.
    #[serde(rename = "i")]
    pub sign: String,
    /// As in [`aere_wire::About::kind`].
    #[serde(rename = "k")]
    pub kind: String,
    #[serde(rename = "n")]
    pub name: String,
    #[serde(rename = "r")]
    pub route: Route,
    #[serde(rename = "v")]
    version: i64,
}

impl Invite {
    const SCHEME: &str = "aere-mac:";

    pub fn new(name: String, kind: String, sign: String, route: Route) -> Self {
        Self {
            sign,
            kind,
            name,
            route,
            version: 1,
        }
    }

    pub fn text(&self) -> String {
        Self::SCHEME.to_owned() + &LINK_TEXT.encode(aere_wire::line(self))
    }

    /// Reads what the person pasted. `None`: it is something else, a setup link say.
    pub fn read(pasted: &str) -> Option<Result<Self, LinkProblem>> {
        after_scheme(pasted, Self::SCHEME).map(|rest| read_either_way(rest, Self::from_json))
    }

    fn from_json(json: &[u8]) -> Result<Self, LinkProblem> {
        let mut invite: Self = serde_json::from_slice(json).map_err(|_| LinkProblem::Unreadable)?;
        if !is_sign(&invite.sign) {
            return Err(LinkProblem::Unreadable);
        }
        invite.route = clean_route(&invite.route).ok_or(LinkProblem::Unreadable)?;
        invite.name = clean_name(&invite.name);
        Ok(invite)
    }
}

/// What a machine that is reached over SSH shows and the other one reads: "aere-setup:…". It holds a key that works for ten minutes, and
/// with which the other machine gets as far as Aere's own question ([`crate::authorized_keys`]). So: never into a log.
#[derive(PartialEq)]
pub struct SetupLink {
    /// The host's name for people, its key ([`crate::Identity::id`]), and the account there.
    pub name: String,
    pub host: String,
    pub user: String,
    /// Where it may be reached, the best first.
    pub addresses: Vec<String>,
    /// Its SSH host key ("ssh-ed25519 AAAA…"), so that the other machine knows it reached the right one.
    pub host_key: String,
    pub key: SshKey,
    /// Seconds since 1970.
    pub expires: f64,
}

/// A [`SetupLink`] as it travels.
#[derive(Serialize, Deserialize)]
struct SetupText {
    #[serde(rename = "a")]
    addresses: Vec<String>,
    #[serde(rename = "e")]
    expires: f64,
    #[serde(rename = "h")]
    host: String,
    #[serde(rename = "k")]
    host_key: String,
    #[serde(rename = "n")]
    name: String,
    #[serde(rename = "s")]
    secret: String,
    #[serde(rename = "u")]
    user: String,
    #[serde(rename = "v")]
    version: i64,
}

impl Drop for SetupText {
    fn drop(&mut self) {
        self.secret.zeroize();
    }
}

impl SetupLink {
    const SCHEME: &str = "aere-setup:";

    pub fn text(&self) -> Zeroizing<String> {
        let json = Zeroizing::new(aere_wire::line(&SetupText {
            addresses: self.addresses.clone(),
            expires: self.expires,
            host: self.host.clone(),
            host_key: self.host_key.clone(),
            name: self.name.clone(),
            secret: self.key.secret_text(),
            user: self.user.clone(),
            version: 1,
        }));
        let mut text = Zeroizing::new(String::with_capacity(
            Self::SCHEME.len() + json.len().div_ceil(3) * 4,
        ));
        text.push_str(Self::SCHEME);
        LINK_TEXT.encode_string(&*json, &mut text);
        text
    }

    /// Reads what the person pasted: line breaks and spaces that a chat app put in are fine. `now`: seconds since 1970.
    pub fn read(pasted: &str, now: f64) -> Result<Self, LinkProblem> {
        let rest = after_scheme(pasted, Self::SCHEME).ok_or(LinkProblem::Unreadable)?;
        let link = read_either_way(rest, Self::from_json)?;
        // Said this way round, a time that is no number is over.
        if link.expires + LATE > now {
            Ok(link)
        } else {
            Err(LinkProblem::Expired)
        }
    }

    /// Everything in it that ends up on ssh's command line or in a file it reads is checked, as if someone else had made the link.
    fn from_json(json: &[u8]) -> Result<Self, LinkProblem> {
        let read = |json| {
            let text: SetupText = serde_json::from_slice(json).ok()?;
            let addresses = text.addresses.iter().take(MAX_ADDRESSES);
            let addresses: Vec<_> = addresses.filter(|one| is_address(one)).cloned().collect();
            if addresses.is_empty() || !is_user(&text.user) || !is_id(&text.host) {
                return None;
            }
            Some(Self {
                name: clean_name(&text.name),
                host: text.host.clone(),
                user: text.user.clone(),
                addresses,
                host_key: clean_public_line(&text.host_key)?,
                key: SshKey::from_secret(&Zeroizing::new(read_32(&text.secret)?)),
                expires: text.expires,
            })
        };
        read(json).ok_or(LinkProblem::Unreadable)
    }
}

/// What stands after `scheme`, in whatever case a phone's keyboard wrote it.
fn after_scheme<'a>(pasted: &'a str, scheme: &str) -> Option<&'a str> {
    // Characters are counted only where there can't be too many.
    if pasted.len() > 4 * MAX_LINK_CHARACTERS || pasted.chars().count() > MAX_LINK_CHARACTERS {
        return None;
    }
    let start = pasted.to_ascii_lowercase().find(scheme)?;
    Some(&pasted[start + scheme.len()..])
}

/// `rest` with all its line breaks taken out, or, where other words stand after the link ("Sent from my Mac"), its first word.
fn read_either_way<T>(
    rest: &str,
    from_json: impl Fn(&[u8]) -> Result<T, LinkProblem>,
) -> Result<T, LinkProblem> {
    #[derive(Deserialize)]
    struct Version {
        v: i64,
    }
    let read = |text: &str| {
        let json = LINK_TEXT.decode(text).map(Zeroizing::new);
        let json = json.map_err(|_| LinkProblem::Unreadable)?;
        match serde_json::from_slice(&json) {
            Ok(Version { v: 1 }) => from_json(&json),
            Ok(Version { v }) if v > 1 => Err(LinkProblem::Newer),
            _ => Err(LinkProblem::Unreadable),
        }
    };
    let mut whole = Zeroizing::new(String::with_capacity(rest.len()));
    whole.extend(rest.chars().filter(|one| !one.is_whitespace()));
    match read(&whole) {
        Err(LinkProblem::Unreadable) => read(rest.split_whitespace().next().unwrap_or_default()),
        answer => answer,
    }
}

/// Another machine said this: only what can be an address, each once, and not too many. `None`: nothing of it can be used.
pub fn clean_route(route: &Route) -> Option<Route> {
    let mut seen = BTreeSet::new();
    let addresses: Vec<_> = route
        .addresses
        .iter()
        .filter(|address| is_address(address) && seen.insert(*address))
        .take(MAX_ADDRESSES)
        .cloned()
        .collect();
    // Never one of the system's own ports.
    (route.port >= 1024 && !addresses.is_empty()).then_some(Route {
        addresses,
        port: route.port,
    })
}

/// A name or number alone: no port, no account, and nothing that `ssh` would read as an option.
pub(crate) fn is_address(text: &str) -> bool {
    // One colon is a port's; an IPv6 address has more.
    is_word(text, ":%") && text.matches(':').count() != 1
}

/// The name of an account.
pub(crate) fn is_user(text: &str) -> bool {
    is_word(text, "+")
}

fn is_word(text: &str, also: &str) -> bool {
    let may_be = |one: char| {
        one.is_alphabetic() || one.is_ascii_digit() || "._-".contains(one) || also.contains(one)
    };
    !text.is_empty() && text.len() <= 253 && !text.starts_with('-') && text.chars().all(may_be)
}
