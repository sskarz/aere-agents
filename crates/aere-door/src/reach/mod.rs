//! The other machines that this one opens.

mod link;
mod others;

#[cfg(test)]
pub(crate) use link::{Act, Link, State, Trouble};
pub(crate) use others::{Do, Found, Others, Place};
