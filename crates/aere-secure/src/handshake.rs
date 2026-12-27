use std::sync::Arc;

use aere_wire::{DeviceKind, Greeting, OLDEST_VERSION, Refusal, VERSION};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use sha2::{Digest as _, Sha256};

use crate::identity::{Identity, is_id, is_signed, read_32, sign_of};
use crate::names::{clean, clean_name};

/// What both sides said, for the signatures and the six digits. A word changed on the way gives other ones.
struct Together<'a> {
    version: i64,
    device: &'a str,
    device_name: &'a str,
    sealed: &'a str,
    /// As the device said it. An Aere that speaks version 1 doesn't know of it, so it isn't in that one's.
    kind: Option<&'a str>,
    host: &'a str,
    host_name: &'a str,
    host_nonce: &'a str,
    /// Of the direct line this is said on; `None` over SSH. Someone in between has another one with each side.
    binding: Option<&'a str>,
}

#[derive(Clone, Copy)]
struct Digest([u8; 32]);

impl Together<'_> {
    fn digest(&self) -> Digest {
        let version = self.version.to_string();
        let mut parts = vec![
            "aere-attach",
            &version,
            self.device,
            self.device_name,
            self.sealed,
            self.host,
            self.host_name,
            self.host_nonce,
        ];
        if self.version >= 2 {
            parts.push(self.kind.unwrap_or_default());
        }
        if let Some(binding) = self.binding {
            parts.extend(["direct", binding]);
        }
        let mut hash = Sha256::new();
        for part in parts {
            // Its length first: "ab" + "c" is not "a" + "bc". No line is as long as four bytes can say.
            hash.update((part.len() as u32).to_be_bytes());
            hash.update(part);
        }
        Digest(hash.finalize().into())
    }
}

impl Digest {
    fn for_host(&self) -> Vec<u8> {
        [b"aere-attach host ", &self.0[..]].concat()
    }

    fn for_device(&self) -> Vec<u8> {
        [b"aere-attach device ", &self.0[..]].concat()
    }

    /// "482 913". `nonce`: the device's bytes, which it showed last.
    fn code(&self, nonce: &str) -> String {
        let hash = Sha256::new()
            .chain_update(b"aere-attach code ")
            .chain_update(self.0)
            .chain_update(nonce)
            .finalize();
        let mut first = [0; 8];
        first.copy_from_slice(&hash[..8]);
        let number = u64::from_be_bytes(first) % 1_000_000;
        format!("{:03} {:03}", number / 1_000, number % 1_000)
    }
}

pub(crate) fn new_nonce() -> String {
    STANDARD.encode(*crate::random())
}

fn sealed(nonce: &str) -> String {
    let hash = Sha256::new()
        .chain_update(b"aere-attach nonce ")
        .chain_update(nonce);
    STANDARD.encode(hash.finalize())
}

fn is_nonce(text: &str) -> bool {
    read_32(text).is_some()
}

/// The side that opens another machine's projects. Send [`Self::hello`], then what [`Self::receive`] says.
pub struct DeviceHandshake {
    identity: Arc<Identity>,
    name: String,
    kind: DeviceKind,
    nonce: String,
    known_host: Option<String>,
    sign: Option<String>,
    binding: Option<String>,
    host: Option<Host>,
}

struct Host {
    id: String,
    name: String,
    code: String,
}

#[derive(Debug, PartialEq, Eq)]
pub enum DeviceStep {
    Send(Greeting),
    /// The person has to allow this device on the host: show these digits.
    ShowCode(String),
    /// It is in. `host`: that machine's key, which it proved.
    Welcome {
        host: String,
        name: String,
        /// The host's Aere version.
        app: String,
    },
    Refused(Refusal),
    /// The machine answering isn't the one that was known here.
    OtherHost {
        name: String,
    },
}

impl DeviceHandshake {
    /// `known_host`: the key of the machine this has to be; `None`: the first time. `binding`: [`crate::SecureLine::binding`]; `None` over
    /// SSH only.
    pub fn new(
        identity: Arc<Identity>,
        name: &str,
        kind: DeviceKind,
        known_host: Option<String>,
        binding: Option<String>,
    ) -> Self {
        Self::with_nonce(identity, name, kind, known_host, binding, new_nonce())
    }

    pub(crate) fn with_nonce(
        identity: Arc<Identity>,
        name: &str,
        kind: DeviceKind,
        known_host: Option<String>,
        binding: Option<String>,
        nonce: String,
    ) -> Self {
        Self {
            identity,
            name: clean_name(name),
            kind,
            nonce,
            known_host,
            sign: None,
            binding,
            host: None,
        }
    }

    /// The machine's mark ([`crate::sign_of`]), where the person picked it by that: another one is told nothing more, and shows no digits.
    #[must_use]
    pub fn only(mut self, sign: Option<String>) -> Self {
        self.sign = sign;
        self
    }

    fn kind(&self) -> &'static str {
        match self.kind {
            DeviceKind::Mac => "mac",
            DeviceKind::Phone => "phone",
        }
    }

    /// A phone wants a host that knows what a phone is and holds it to its limits.
    fn oldest(&self) -> i64 {
        match self.kind {
            DeviceKind::Mac => OLDEST_VERSION,
            DeviceKind::Phone => 2,
        }
    }

    pub fn hello(&self) -> Greeting {
        Greeting::Hello {
            version: VERSION,
            oldest: self.oldest(),
            device: self.identity.id().to_owned(),
            name: self.name.clone(),
            sealed: sealed(&self.nonce),
            kind: Some(self.kind().to_owned()),
        }
    }

    pub fn receive(&mut self, greeting: &Greeting) -> DeviceStep {
        match greeting {
            Greeting::Refused { why } => DeviceStep::Refused(*why),
            Greeting::Challenge {
                version,
                host,
                name,
                nonce,
                signature,
            } => self.challenged(*version, host, name, nonce, signature),
            // Its own digits, never the ones sent: they only match if both sides heard the same.
            Greeting::Waiting { .. } => match &self.host {
                Some(host) => DeviceStep::ShowCode(host.code.clone()),
                None => DeviceStep::Refused(Refusal::WrongProof),
            },
            Greeting::Welcome { app } => match &self.host {
                Some(host) => DeviceStep::Welcome {
                    host: host.id.clone(),
                    name: host.name.clone(),
                    app: clean(app).chars().take(40).collect(),
                },
                None => DeviceStep::Refused(Refusal::WrongProof),
            },
            Greeting::Hello { .. } | Greeting::Prove { .. } => {
                DeviceStep::Refused(Refusal::WrongProof)
            }
        }
    }

    fn challenged(
        &mut self,
        version: i64,
        host: &str,
        host_name: &str,
        host_nonce: &str,
        signature: &str,
    ) -> DeviceStep {
        // Its own greeting, sent back to it on the same line, has every signature right.
        let is_itself = host == self.identity.id();
        if self.host.is_some() || is_itself || !is_nonce(host_nonce) {
            return DeviceStep::Refused(Refusal::WrongProof);
        }
        if version < self.oldest() {
            return DeviceStep::Refused(Refusal::HostIsOlder);
        }
        if version > VERSION {
            return DeviceStep::Refused(Refusal::DeviceIsOlder);
        }
        let digest = Together {
            version,
            device: self.identity.id(),
            device_name: &self.name,
            sealed: &sealed(&self.nonce),
            kind: Some(self.kind()),
            host,
            host_name,
            host_nonce,
            binding: self.binding.as_deref(),
        }
        .digest();
        if !is_signed(&digest.for_host(), host, signature) {
            return DeviceStep::Refused(Refusal::WrongProof);
        }
        let name = clean_name(host_name);
        let is_known = self.known_host.as_ref().is_none_or(|known| known == host);
        if !is_known || self.sign.as_ref().is_some_and(|it| *it != sign_of(host)) {
            return DeviceStep::OtherHost { name };
        }
        self.host = Some(Host {
            id: host.to_owned(),
            name,
            code: digest.code(&self.nonce),
        });
        DeviceStep::Send(Greeting::Prove {
            signature: self.identity.sign(&digest.for_device()),
            nonce: self.nonce.clone(),
        })
    }
}

/// The side whose projects are opened. Only the [`crate::Gate`] uses it, so that no greeting is answered uncounted.
pub(crate) struct HostHandshake {
    name: String,
    binding: Option<String>,
    nonce: String,
    state: HostState,
}

enum HostState {
    New,
    Challenged {
        device: Device,
        sealed: String,
        digest: Digest,
    },
    Over,
}

/// Who says hello.
#[derive(Clone)]
pub(crate) struct Device {
    pub id: String,
    pub name: String,
    pub kind: DeviceKind,
}

pub(crate) enum HostStep {
    Send(Greeting),
    /// It holds the key it says it does. Whether it may come in is not decided here.
    Proved {
        device: Device,
        code: String,
    },
}

impl HostHandshake {
    pub fn new(name: &str, binding: Option<String>, nonce: String) -> Self {
        Self {
            name: clean_name(name),
            binding,
            nonce,
            state: HostState::New,
        }
    }

    /// One hello and one proof, each once; after anything else nothing more is answered.
    pub fn receive(
        &mut self,
        greeting: &Greeting,
        identity: &Identity,
    ) -> Result<HostStep, Refusal> {
        let state = std::mem::replace(&mut self.state, HostState::Over);
        match (state, greeting) {
            (
                HostState::New,
                Greeting::Hello {
                    version,
                    oldest,
                    device,
                    name,
                    sealed,
                    kind,
                },
            ) => {
                if *version < OLDEST_VERSION {
                    return Err(Refusal::DeviceIsOlder);
                }
                if *oldest > VERSION {
                    return Err(Refusal::HostIsOlder);
                }
                let is_itself = device == identity.id();
                // No kind and an empty one are signed the same, and only the first is a Mac.
                let is_odd = kind.as_deref() == Some("");
                if !is_id(device) || is_itself || !is_nonce(sealed) || is_odd {
                    return Err(Refusal::WrongProof);
                }
                let version = VERSION.min(*version);
                let digest = Together {
                    version,
                    device,
                    device_name: name,
                    sealed,
                    kind: kind.as_deref(),
                    host: identity.id(),
                    host_name: &self.name,
                    host_nonce: &self.nonce,
                    binding: self.binding.as_deref(),
                }
                .digest();
                self.state = HostState::Challenged {
                    device: Device {
                        id: device.clone(),
                        // Signed as it was said, shown as it is clean. Today's Mac refuses a name that isn't clean already. That would turn
                        // away a person whose system knows a newer emoji than this one.
                        name: clean_name(name),
                        kind: DeviceKind::from_said(kind.as_deref()),
                    },
                    sealed: sealed.clone(),
                    digest,
                };
                Ok(HostStep::Send(Greeting::Challenge {
                    version,
                    host: identity.id().to_owned(),
                    name: self.name.clone(),
                    nonce: self.nonce.clone(),
                    signature: identity.sign(&digest.for_host()),
                }))
            }
            (
                HostState::Challenged {
                    device,
                    sealed: promised,
                    digest,
                },
                Greeting::Prove { signature, nonce },
            ) => {
                if !is_nonce(nonce)
                    || sealed(nonce) != promised
                    || !is_signed(&digest.for_device(), &device.id, signature)
                {
                    return Err(Refusal::WrongProof);
                }
                Ok(HostStep::Proved {
                    device,
                    code: digest.code(nonce),
                })
            }
            _ => Err(Refusal::WrongProof),
        }
    }
}
