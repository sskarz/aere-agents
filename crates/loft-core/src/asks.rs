// Changed for Aere Agents: new here.
//! One question over HTTP at a time, for `keys.rs` and `opencode_accounts.rs`. The
//! daemon has the way ([`Web`]); in tests nobody is asked.

use loft_protocol::SecretString;
use std::sync::Arc;
use std::time::Duration;

/// What is read of an answer at most. OpenCode's list of services is the
/// longest, with some hundred kilobytes.
pub const LONGEST_ANSWER: u64 = 8 << 20;

/// Its headers and its body may hold a key: neither is ever logged.
#[derive(Debug)]
pub struct Ask {
    pub method: &'static str,
    pub address: String,
    pub headers: Vec<(&'static str, SecretString)>,
    /// JSON.
    pub body: Option<SecretString>,
    /// How long all of it may take.
    pub within: Duration,
}

impl Ask {
    /// Whether it is for this computer itself.
    pub fn is_here(&self) -> bool {
        url::Url::parse(&self.address).is_ok_and(|address| is_here(&address))
    }
}

#[derive(Debug)]
pub struct Answer {
    pub status: u16,
    pub body: Vec<u8>,
}

impl Answer {
    pub(crate) fn is_ok(&self) -> bool {
        (200..300).contains(&self.status)
    }

    pub(crate) fn json(&self) -> Option<serde_json::Value> {
        serde_json::from_slice(&self.body).ok()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoAnswer {
    /// Nobody answered in time.
    Silence,
    /// More than [`LONGEST_ANSWER`].
    TooLong,
}

/// The way there. It follows no redirect, keeps nothing, and asks this
/// computer itself without a proxy.
pub trait Web: Send + Sync {
    fn ask(&self, ask: &Ask) -> Result<Answer, NoAnswer>;
}

pub(crate) async fn ask(web: &Option<Arc<dyn Web>>, ask: Ask) -> Result<Answer, NoAnswer> {
    let Some(web) = web.clone() else {
        return Err(NoAnswer::Silence);
    };
    let asked = tokio::task::spawn_blocking(move || web.ask(&ask)).await;
    asked.unwrap_or(Err(NoAnswer::Silence))
}

/// Whether `address` is on this computer.
pub(crate) fn is_here(address: &url::Url) -> bool {
    match address.host() {
        Some(url::Host::Ipv4(ip)) => ip == std::net::Ipv4Addr::LOCALHOST,
        Some(url::Host::Ipv6(ip)) => ip == std::net::Ipv6Addr::LOCALHOST,
        Some(url::Host::Domain(name)) => name.eq_ignore_ascii_case("localhost"),
        None => false,
    }
}
