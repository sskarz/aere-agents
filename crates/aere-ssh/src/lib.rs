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
pub use aere_wire::{WorkHere, WorkOpening as Opening, WorkRule as Rule};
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
