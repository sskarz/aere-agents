//! How Aere's machines know each other, and the encrypted line between them. The same as in today's Mac browser and iPhone app
//! (`Remote…` in sskarz/aere-browser), so each opens what the other seals.
//!
//! Nothing here has a socket, a window or a clock: bytes and the time come in, bytes and what to do go out.
//!
//! | | |
//! |---|---|
//! | [`SecureLine`] | Two machines without SSH: new keys for each line (X25519, HKDF-SHA256), every frame sealed with a counter (ChaCha20-Poly1305) |
//! | [`DirectLine`] | One such line used both ways at once, each way with its own handshake |
//! | [`Identity`] | A machine's lasting key (Ed25519), what it signs, and its short mark |
//! | [`DeviceHandshake`], [`Gate`] | The greeting: both prove their keys, and both people see the same six digits. The gate decides who comes in, and counts the tries |
//! | [`Invite`], [`SetupLink`] | What a machine shows as a code, and what is read from something pasted |
//! | [`SshKey`], [`OwnKeyRoute`], [`authorized_keys`] | The same over SSH, for a machine that was set up with a link |
//! | [`KeyStore`] | Keys in files that only the person can read |
//!
//! # What keeps somebody in between out
//!
//! They have a line of their own with each side. Both sides sign what was said together with the keys of their line
//! ([`SecureLine::binding`]), so a signature can't be passed on, and the digits are made of the same: the two people see different
//! ones. Each side fixes its random bytes before it knows the other's, so the digits can't be chosen. But a device can work them out
//! before anybody is asked, and could begin again until they fit: one chance in a million each time. [`Gate`] counts these, on every way
//! in, and lets none of them wait.
//!
//! # What this can't do
//!
//! A program that runs as the person, outside any sandbox, can read the person's files, the keys here too. The keys keep machines
//! and other accounts out, not such a program.
//!
//! Nothing that holds a key has a `{:?}`, and what holds one wipes it when it is let go. Copies that the compiler makes on the stack it
//! can't reach.
//!
//! # What whoever uses this has to do
//!
//! - Close a connection that is silent, or whose greeting isn't done within [`GREETING_TIME`], and keep only so many at once.
//! - Close a line when it is told to: a [`Step::Refuse`], a [`Next::Leave`]. What comes on it after that is still somebody else's. Only
//!   where [`DirectLine::peer`] is that device already, [`DirectLine::end_answering`] after a refusal and [`DirectLine::end_use`] after a leave are enough: the
//!   other way goes on.
//! - Let no connection from this same machine ask, nor one from a program that a chat's agent started: an agent could bring up a question.
//! - Give a [`DeviceHandshake`] the host's key wherever it is known, after a [`SetupLink`] too. Over SSH nothing else ties it to the line.
//! - Before it does what a device asks, look at [`Gate::is_still_allowed`], and at the kind that [`Step::Welcome`] said: a phone may do less.
//! - Let a device do nothing besides opening projects but what [`Gate::grants`] says, asked again each time, and before
//!   [`Gate::devices`] are saved, save what [`Gate::sign_grants`] gives.
//! - Take a device's key out of `authorized_keys` where it leaves [`Gate::devices`], and the one of a link where sharing stops.
//! - Never log a link, a key or a pasted text.

#![deny(clippy::undocumented_unsafe_blocks)]

mod direct;
mod gate;
mod handshake;
mod identity;
mod keys;
mod line;
mod links;
mod names;
mod ssh;

#[cfg(test)]
mod tests;

pub use direct::{DirectLine, Heard, MAX_STRANGER_ASKS, Over, Said};
pub use gate::{
    ANSWER_TIME, Allowed, Asking, GREETING_TIME, Gate, Guest, MAX_STRANGER_TRIES, MAX_TRIES,
    MAX_UNASKED_NOES, Next, Now, Pairing, REACHING_TIME, Step, TRIES_TIME, Way,
};
pub use handshake::{DeviceHandshake, DeviceStep};
pub use identity::{GrantStamp, Identity, clean_sign, is_presence, sign_of, verifies};
pub use keys::{KeyProblem, KeyStore};
pub use line::{Channel, Frame, FrameKind, Problem, SecureLine, Side};
pub use links::{Invite, LINK_LIFETIME, LinkProblem, SetupLink, clean_kind, clean_route};
pub use names::{clean_name, is_blank};
pub use ssh::{OwnKeyRoute, SshKey, SshPublicKey, authorized_keys};

use zeroize::Zeroizing;

/// From the system. Going on with anything else would be worse than ending here, and no system Aere runs on fails at it.
fn random() -> Zeroizing<[u8; 32]> {
    let mut bytes = Zeroizing::new([0; 32]);
    getrandom::fill(&mut *bytes).expect("the system has no random bytes");
    bytes
}
