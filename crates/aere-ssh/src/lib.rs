//! An agent works on another of the person's machines with the `ssh` it knows, and with `scp`, `rsync` and `git` that go through it
//! (aere-browser's `docs/features/agents-on-other-machines.md`; `RemoteWork.swift` there is the same). Aere carries it on the encrypted line
//! the two machines have anyway, so remote login stays off and no port opens. There the system's own `sshd` serves the one connection as the
//! person.
//!
//! Here: who may, by which name a machine goes, the texts of the files `ssh` and `sshd` read ([`files`]), and that one `sshd` ([`Session`]).
//! The keys in those files are made anew each time and let nobody in by themselves: only a stream that Aere there opened reaches that `sshd`.
//!
//! Whoever uses it has to ask [`Rule::both`] at every message, not only at the first, and drop the [`Session`] when the answer changes.

#![deny(clippy::undocumented_unsafe_blocks)]

pub mod files;
mod names;
#[cfg(unix)]
mod processes;
#[cfg(unix)]
mod session;

pub use aere_secure::SshKey;
pub use names::{Named, alias, aliases};
#[cfg(unix)]
pub use processes::{account, asked_of};
#[cfg(unix)]
pub use session::Session;

/// What the person's other machines are told of this account, if agents can work on it at all. Not on Windows.
#[cfg(not(unix))]
pub fn account() -> Option<String> {
    None
}

use serde::{Deserialize, Deserializer, Serialize};

/// Whether agents may work on a machine.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Rule {
    /// The person is asked once in each chat.
    #[default]
    Ask,
    Always,
    Never,
}

impl Rule {
    /// What counts, of the rule on the machine they would work on and the one for it where they run: a never on either side, else an
    /// always on either.
    pub fn both(there: Self, here: Self) -> Self {
        match (there, here) {
            (Self::Never, _) | (_, Self::Never) => Self::Never,
            (Self::Always, _) | (_, Self::Always) => Self::Always,
            _ => Self::Ask,
        }
    }
}

/// One a newer Aere may say is none this one can hold to.
impl<'de> Deserialize<'de> for Rule {
    fn deserialize<D: Deserializer<'de>>(from: D) -> Result<Self, D::Error> {
        Ok(match String::deserialize(from)?.as_str() {
            "ask" => Self::Ask,
            "always" => Self::Always,
            _ => Self::Never,
        })
    }
}

/// What a machine says to another one about agents that work on it. Never to a phone.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkHere {
    pub rule: Rule,
    /// The account commands run as there.
    pub user: String,
}

/// Opens a stream of the kind `ssh`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Opening {
    /// The public key `ssh` signs in with ("ssh-ed25519 AAAA…").
    pub key: String,
}

#[cfg(test)]
mod tests {
    use super::Rule::{self, Always, Ask, Never};

    #[test]
    fn a_never_on_either_side_wins() {
        for (there, here, both) in [
            (Never, Always, Never),
            (Always, Never, Never),
            (Ask, Always, Always),
            (Always, Ask, Always),
            (Ask, Ask, Ask),
        ] {
            assert_eq!(Rule::both(there, here), both, "{there:?} {here:?}");
        }
        let read: Vec<Rule> =
            serde_json::from_str(r#"["ask","always","never","sometimes"]"#).unwrap();
        assert_eq!(read, [Ask, Always, Never, Never]);
        assert_eq!(serde_json::to_string(&Always).unwrap(), r#""always""#);
    }
}
