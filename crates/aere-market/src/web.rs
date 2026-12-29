//! The way to the network, which whoever uses this brings, and asking a busy server again.

use aere_kit::{Refusal, too_big};
use std::io::Write;
use std::time::Duration;

/// Why nothing came.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Failure {
    NotThere,
    /// It was asked too often.
    TooOften,
    /// It can't answer now.
    Busy,
    TooBig,
    Unreachable,
    /// It is at another address now. (It isn't followed there: only the one that was asked for vouches for it.)
    Moved,
    /// Nobody waits for it any more.
    Stopped,
}

impl From<Failure> for Refusal {
    fn from(failure: Failure) -> Self {
        let why = match failure {
            Failure::TooBig => return too_big::<()>().unwrap_err(),
            Failure::NotThere => "Its files aren’t where its marketplace says they are.",
            Failure::TooOften => "Its server was asked too often. Try again in a few minutes.",
            Failure::Busy | Failure::Unreachable => {
                "Aere couldn’t download it. Check your connection, then try again."
            }
            Failure::Moved => "It has moved, and its marketplace doesn’t say so yet.",
            Failure::Stopped => "It was stopped.",
        };
        Self(why.into())
    }
}

pub trait Web: Send + Sync {
    /// Writes what is at `address` (https) into `into`: up to `limit` bytes, for nobody signed in, and with no other server in between. Nothing
    /// is written before the server said that it is there.
    fn get(
        &self,
        address: &str,
        limit: u64,
        into: &mut dyn Write,
        is_stopped: &dyn Fn() -> bool,
    ) -> Result<(), Failure>;
}

/// How often a busy server is asked, and how long the first rest is. (GitHub's is busy at times, for a few seconds.)
#[derive(Debug, Clone, Copy)]
pub(crate) struct Patience {
    pub tries: u32,
    pub rest: Duration,
    /// Whether it is asked again after it said that it was asked too often.
    pub is_stubborn: bool,
}

impl Patience {
    pub const ONCE: Self = Self::of(1);
    pub const LONG: Self = Self::of(6);

    const fn of(tries: u32) -> Self {
        Self {
            tries,
            rest: Duration::from_millis(400),
            is_stubborn: true,
        }
    }
}

pub(crate) fn get(
    web: &dyn Web,
    address: &str,
    limit: u64,
    into: &mut dyn Write,
    mut patience: Patience,
    is_stopped: &dyn Fn() -> bool,
) -> Result<(), Failure> {
    loop {
        let failure = match web.get(address, limit, into, is_stopped) {
            Err(failure) => failure,
            Ok(()) => return Ok(()),
        };
        let is_again = match failure {
            Failure::Busy => true,
            Failure::TooOften => patience.is_stubborn,
            _ => false,
        };
        patience.tries = patience.tries.saturating_sub(1);
        if !is_again || patience.tries == 0 {
            return Err(failure);
        }
        // (A longer rest each time, and not all of them at once.)
        let percent = 70 + u32::from(some_byte()) * 60 / 255;
        rest(patience.rest * percent / 100, is_stopped)?;
        patience.rest *= 2;
    }
}

fn some_byte() -> u8 {
    use std::hash::BuildHasher as _;
    std::collections::hash_map::RandomState::new().hash_one(0) as u8
}

fn rest(mut time: Duration, is_stopped: &dyn Fn() -> bool) -> Result<(), Failure> {
    while !time.is_zero() {
        if is_stopped() {
            return Err(Failure::Stopped);
        }
        let some = time.min(Duration::from_millis(100));
        std::thread::sleep(some);
        time -= some;
    }
    Ok(())
}
