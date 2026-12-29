//! The marketplaces the agents themselves have, for a project: what is in them ([`Markets`]), one plugin's files with everything in them that
//! an agent would load or run ([`Look`]), and the words for it ([`words`]).
//!
//! Asked for only while the person has the marketplace open or looks at a plugin, never by itself. Nothing is sent but the name of a public
//! file: no account, no cookies, nothing about the person or the project. Nothing that comes is run here. Keeping a plugin in a project is
//! `aere-kit`'s.
//!
//! The way to the network ([`Web`]) and what the agents' own programs say ([`Own`]) come from whoever uses it. Nothing here is `async`: what
//! goes to the network or unpacks something blocks its thread.

mod archive;
pub mod catalog;
mod look;
mod markets;
mod pictures;
#[cfg(test)]
mod tests;
mod web;
pub mod words;

pub use catalog::{Kind, Listing};
pub use look::{Archives, KEPT_FOR, Look};
pub use markets::{MAX_ADDED, Markets, Own};
pub use pictures::Pictures;
pub use web::{Failure, Web};
