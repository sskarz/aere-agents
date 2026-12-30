//! The other machines that this one opens.

mod link;
mod mirror;
mod others;
mod pages;
mod said;
mod terminals;
mod works;

#[cfg(test)]
pub(crate) use link::{Act, Link, State, Trouble};
#[cfg(test)]
pub(crate) use mirror::Mirror;
pub use mirror::Told;
pub(crate) use others::{Do, Found, Others, Place};
pub(crate) use pages::Came;
pub(crate) use works::WorkMoved;
pub use works::WorkThere;
