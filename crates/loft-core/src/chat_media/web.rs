// Added for Aere Agents.
//! Asks the web for one picture: without cookies, a sign-in or where it stands, only on the open internet, and at no address that it
//! is sent on to and may not go. The names are looked up here, and the connection goes to the very addresses that were looked at.

use super::address::{is_open, is_public, is_refused, may_be_asked, site};
use std::io::Read;
use std::net::{IpAddr, SocketAddr};
use std::time::{Duration, Instant};
use url::{Host, Url};

/// The biggest picture that is taken from the web.
pub(super) const MOST_BYTES: u64 = 24 * 1024 * 1024;
const SENT_ON: usize = 5;

/// The way to the web, which the daemon brings.
pub trait PictureWeb: Send + Sync {
    /// The addresses of `host`, none if nobody knows it.
    fn look_up(&self, host: &str, port: u16) -> Vec<IpAddr>;
    /// One request to `url`, over a connection to one of `addresses`: it goes nowhere else, wherever the answer sends it.
    fn ask(
        &self,
        url: &Url,
        addresses: &[SocketAddr],
        within: Duration,
    ) -> Result<WebAnswer, NoPicture>;
}

pub struct WebAnswer {
    pub status: u16,
    /// Where it sends on to.
    pub location: Option<String>,
    /// What it says it is.
    pub mime: String,
    pub body: Box<dyn Read + Send>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoPicture {
    /// Nobody was reached in time.
    Offline,
    /// The connection isn't a safe one, or what came makes no sense.
    Bad,
}

/// Where a picture that is asked for may be sent on to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Leave {
    OpenHosts,
    /// And to the open hosts.
    ItsSite,
    /// The person pressed it, or wrote the address.
    Anywhere,
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum Got {
    Bytes(Vec<u8>, String),
    /// A video or a sound, of which nothing was read.
    Plays(String),
    /// Sent on to where only a press may go.
    Elsewhere,
    Missing,
    Offline,
    /// No picture, or no answer that makes sense.
    Nothing,
}

pub(super) fn fetch(
    web: &dyn PictureWeb,
    mut url: Url,
    leave: Leave,
    is_pressed: bool,
    within: Duration,
) -> Got {
    let until = Instant::now() + within;
    let own_site = site(&url);
    for _ in 0..=SENT_ON {
        let port = url.port_or_known_default().unwrap_or(443);
        let addresses = match url.host() {
            Some(Host::Domain(name)) => web.look_up(name, port),
            Some(Host::Ipv4(ip)) => vec![ip.into()],
            Some(Host::Ipv6(ip)) => vec![ip.into()],
            None => return Got::Nothing,
        };
        // (One of them at home is enough: which one it goes to isn't ours to say.)
        if addresses.is_empty() || !addresses.iter().all(|ip| is_public(*ip)) {
            return Got::Offline;
        }
        let addresses: Vec<_> = addresses
            .into_iter()
            .map(|ip| SocketAddr::new(ip, port))
            .collect();
        let left = until.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Got::Offline;
        }
        let answer = match web.ask(&url, &addresses, left) {
            Ok(answer) => answer,
            Err(NoPicture::Offline) => return Got::Offline,
            Err(NoPicture::Bad) => return Got::Nothing,
        };
        match answer.status {
            200..=299 => return read(answer),
            404 | 410 => return Got::Missing,
            301 | 302 | 303 | 307 | 308 => {}
            _ => return Got::Nothing,
        }
        let next = answer.location.and_then(|to| url.join(&to).ok());
        let Some(next) = next else {
            return Got::Nothing;
        };
        let follows = match leave {
            Leave::Anywhere => true,
            Leave::ItsSite => is_open(&next) || site(&next) == own_site,
            Leave::OpenHosts => is_open(&next),
        };
        if !is_pressed && !(follows && next.scheme() == "https" && may_be_asked(&next)) {
            return Got::Elsewhere;
        }
        if is_refused(&next) {
            return Got::Nothing;
        }
        url = next;
    }
    Got::Nothing
}

fn read(answer: WebAnswer) -> Got {
    let mime = answer.mime.trim().to_ascii_lowercase();
    if mime.starts_with("video/") || mime.starts_with("audio/") {
        return Got::Plays(mime);
    }
    if mime.starts_with("text/html") || mime.starts_with("application/xhtml") {
        return Got::Nothing;
    }
    let mut bytes = Vec::new();
    match answer.body.take(MOST_BYTES + 1).read_to_end(&mut bytes) {
        Err(_) => Got::Offline,
        Ok(_) if bytes.len() as u64 > MOST_BYTES => Got::Nothing,
        Ok(_) => Got::Bytes(bytes, mime),
    }
}
