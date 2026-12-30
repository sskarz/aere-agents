//! Agents of one machine work on another one with `ssh`, in a stream of its own ([`crate::BytesKind::Ssh`]). Who may is not one of the
//! [`crate::Grants`]: it holds for all of the person's machines alike, and never for a phone.

use serde::{Deserialize, Deserializer, Serialize};

/// Whether agents may work on a machine.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum WorkRule {
    /// The person is asked once in each chat.
    #[default]
    Ask,
    Always,
    Never,
}

impl WorkRule {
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
impl<'de> Deserialize<'de> for WorkRule {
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
    pub rule: WorkRule,
    /// The account commands run as there.
    pub user: String,
}

/// Opens a stream of the kind `ssh`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkOpening {
    /// The public key `ssh` signs in with ("ssh-ed25519 AAAA…").
    pub key: String,
}

#[cfg(test)]
mod tests {
    use super::WorkRule::{self, Always, Ask, Never};

    #[test]
    fn a_never_on_either_side_wins() {
        for (there, here, both) in [
            (Never, Always, Never),
            (Always, Never, Never),
            (Ask, Always, Always),
            (Always, Ask, Always),
            (Ask, Ask, Ask),
        ] {
            assert_eq!(WorkRule::both(there, here), both, "{there:?} {here:?}");
        }
        let read: Vec<WorkRule> =
            serde_json::from_str(r#"["ask","always","never","sometimes"]"#).unwrap();
        assert_eq!(read, [Ask, Always, Never, Never]);
        assert_eq!(serde_json::to_string(&Always).unwrap(), r#""always""#);
    }
}
