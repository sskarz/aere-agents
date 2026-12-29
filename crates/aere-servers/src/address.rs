//! Where a tool may be.

use url::{Host, Url};

/// The address in `text`, if that is one on the web.
pub fn web(text: &str) -> Option<Url> {
    let url = Url::parse(text).ok()?;
    (matches!(url.scheme(), "http" | "https")
        && url.host_str().is_some_and(|host| !host.is_empty()))
    .then_some(url)
}

/// Whether what a person typed is meant as an address and not as a command.
pub fn looks_like_web(text: &str) -> bool {
    let text = text.trim();
    let starts = |with: &str| {
        text.get(..with.len())
            .is_some_and(|start| start.eq_ignore_ascii_case(with))
    };
    (starts("https://") || starts("http://")) && !text.contains(char::is_whitespace)
}

/// Whether a tool may be at `url`: over https, or on this computer or the home network, where people run servers without a certificate.
/// Anywhere else plain http would show the key, and all the tool says, to everyone on the way.
pub fn may_reach(url: &Url) -> bool {
    url.scheme() == "https" || is_nearby(url)
}

/// This computer, a `.local` name, or a private address.
pub fn is_nearby(url: &Url) -> bool {
    match url.host() {
        Some(Host::Ipv4(ip)) => ip.is_loopback() || ip.is_private() || ip.is_link_local(),
        Some(Host::Ipv6(ip)) => match ip.to_ipv4_mapped() {
            Some(ip) => ip.is_loopback() || ip.is_private() || ip.is_link_local(),
            None => ip.is_loopback() || ip.is_unique_local() || ip.is_unicast_link_local(),
        },
        Some(Host::Domain(name)) => {
            let name = name.trim_end_matches('.').to_ascii_lowercase();
            name == "localhost" || name.ends_with(".localhost") || name.ends_with(".local")
        }
        None => false,
    }
}

/// Whether the tool at `server` may send us on to `url` for its sign-in. A tool out on the internet can't make us knock on doors at home.
pub fn may_ask(url: &Url, server: &Url) -> bool {
    if !matches!(url.scheme(), "http" | "https")
        || url.host().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.fragment().is_some()
    {
        return false;
    }
    let is_home = is_nearby(server) || sounds_near(server);
    if is_nearby(url) {
        return is_nearby(server);
    }
    url.scheme() == "https" && (is_home || !sounds_near(url))
}

/// A name that only a home or office network has, or an address that isn't one out on the internet. (Not where we would do without https:
/// that is [`is_nearby`].)
fn sounds_near(url: &Url) -> bool {
    match url.host() {
        Some(Host::Ipv4(ip)) => {
            let [a, b, ..] = ip.octets();
            a == 0 || (a == 100 && (64..128).contains(&b)) || ip.is_broadcast() || ip.is_multicast()
        }
        Some(Host::Ipv6(ip)) => ip.is_unspecified() || ip.is_multicast(),
        Some(Host::Domain(name)) => {
            let name = name.trim_end_matches('.').to_ascii_lowercase();
            let last = name.rsplit_once('.').map(|(_, last)| last);
            const HOME: [&str; 6] = ["lan", "internal", "intranet", "home", "corp", "arpa"];
            last.is_none_or(|last| HOME.contains(&last))
        }
        None => true,
    }
}

/// The site `url` is at: its scheme, its host and its port.
pub fn origin(url: &Url) -> String {
    url.origin().ascii_serialization()
}

pub(crate) fn host(url: &Url) -> &str {
    url.host_str().unwrap_or("It")
}
