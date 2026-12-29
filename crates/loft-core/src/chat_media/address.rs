// Added for Aere Agents.
//! Which web addresses a chat may ask for a picture by itself, and which it may not ask at all. An address can carry words of the chat to
//! whoever has the site, do something there, or lead into the person's own network.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use url::{Host, Url};

/// Longer ones are no picture's address.
const LONGEST: usize = 4096;

/// The address of a picture, video or sound on the web: over https also where the agent wrote http.
pub(crate) fn web_address(target: &str) -> Option<Url> {
    if target.len() > LONGEST {
        return None;
    }
    let mut url = Url::parse(target.trim()).ok()?;
    if !matches!(url.scheme(), "http" | "https") || url.host_str().is_none_or(str::is_empty) {
        return None;
    }
    if url.scheme() == "http" && url.port().is_none() {
        url.set_scheme("https").ok()?;
    }
    Some(url)
}

/// Whether nothing of `url` is asked for, whoever presses: no encrypted address, one with a name and password in it, or one of this
/// computer or its network.
pub(crate) fn is_refused(url: &Url) -> bool {
    let has_password = !url.username().is_empty() || url.password().is_some();
    url.scheme() != "https" || has_password || !url.host().is_some_and(is_public_host)
}

fn is_public_host(host: Host<&str>) -> bool {
    let name = match host {
        Host::Ipv4(ip) => return is_public(IpAddr::V4(ip)),
        Host::Ipv6(ip) => return is_public(IpAddr::V6(ip)),
        Host::Domain(name) => name.trim_end_matches('.').to_ascii_lowercase(),
    };
    // Names that only mean something at home.
    const NEAR: [&str; 13] = [
        ".localhost",
        ".local",
        ".localdomain",
        ".internal",
        ".intranet",
        ".lan",
        ".home",
        ".corp",
        ".private",
        ".home.arpa",
        ".test",
        ".invalid",
        ".example",
    ];
    // (A name without a dot is a printer's or a router's.)
    name.contains('.') && !NEAR.iter().any(|end| name.ends_with(end))
}

/// Whether `ip` is on the internet, not on this computer, its network or anywhere special.
pub(crate) fn is_public(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => is_public_v4(ip),
        IpAddr::V6(ip) => is_public_v6(ip),
    }
}

fn is_public_v4(ip: Ipv4Addr) -> bool {
    !matches!(
        ip.octets(),
        [0 | 10 | 127 | 224.., ..]
            | [100, 64..=127, ..]
            | [169, 254, ..]
            | [172, 16..=31, ..]
            | [192, 168, ..]
            | [192, 0, 0 | 2, _]
            | [198, 18 | 19, ..]
            | [198, 51, 100, _]
            | [203, 0, 113, _]
    )
}

fn is_public_v6(ip: Ipv6Addr) -> bool {
    let parts = ip.segments();
    let inner = |high: u16, low: u16| {
        let ([a, b], [c, d]) = (high.to_be_bytes(), low.to_be_bytes());
        is_public_v4(Ipv4Addr::new(a, b, c, d))
    };
    match parts {
        // This computer, none, and old addresses written as new ones.
        [0, 0, 0, 0, 0, 0 | 0xffff, high, low] => inner(high, low),
        // Those that carry an old one: translated, and 6to4.
        [0x64, 0xff9b, 0, 0, 0, 0, high, low] | [0x2002, high, low, ..] => inner(high, low),
        // Everything that is in use on the internet, without Teredo and what is only for papers.
        [0x2001, 0 | 0xdb8, ..] => false,
        [first, ..] => first & 0xe000 == 0x2000,
    }
}

/// The site `url` belongs to: whoever registered the name. ("alice.github.io" is one of its own.)
pub(crate) fn site(url: &Url) -> Option<String> {
    match url.host()? {
        Host::Domain(name) => {
            let name = name.trim_end_matches('.').to_ascii_lowercase();
            let registered = psl::domain_str(&name).map(str::to_owned);
            Some(registered.unwrap_or(name))
        }
        ip => Some(ip.to_string()),
    }
}

pub(crate) fn host(url: &Url) -> String {
    let host = url.host_str().unwrap_or_default();
    host.trim_end_matches('.').to_ascii_lowercase()
}

/// Big public hosts of pictures: whoever put a picture there can't see that it was asked for, so its address tells nobody anything. None
/// that fetches another address for you, and none that shows how often a picture was seen (Unsplash, Pexels, Imgur): with many pictures to
/// choose from, a count says which one was chosen.
const OPEN: [&str; 21] = [
    "upload.wikimedia.org",
    "thumb.wikimedia.org",
    "m.media-amazon.com",
    "images-na.ssl-images-amazon.com",
    "images-eu.ssl-images-amazon.com",
    "i.ytimg.com",
    "img.youtube.com",
    "raw.githubusercontent.com",
    "user-images.githubusercontent.com",
    "avatars.githubusercontent.com",
    "i.redd.it",
    "pbs.twimg.com",
    "lh3.googleusercontent.com",
    "encrypted-tbn0.gstatic.com",
    "encrypted-tbn1.gstatic.com",
    "encrypted-tbn2.gstatic.com",
    "encrypted-tbn3.gstatic.com",
    "is1-ssl.mzstatic.com",
    "i.scdn.co",
    "image.tmdb.org",
    "i.ebayimg.com",
];

pub(crate) fn is_open(url: &Url) -> bool {
    let host = host(url);
    url.scheme() == "https"
        && url.port().is_none()
        && OPEN.contains(&host.as_str())
        // (Google's picture results. The same hosts also fetch any site's icon.)
        && (!host.ends_with(".gstatic.com") || url.path() == "/images")
}

/// What is counted together: an open host, or a site, which has as many hosts as it likes.
pub(crate) fn place(url: &Url) -> Option<String> {
    if !is_open(url) {
        return site(url);
    }
    Some(match host(url).as_str() {
        // (Wikimedia's two are one.)
        "thumb.wikimedia.org" => "upload.wikimedia.org".to_owned(),
        host => host.to_owned(),
    })
}

/// How many pictures of one place a chat asks for by itself. (Wikimedia publishes a count for each picture and day.)
pub(crate) fn most_of(place: &str) -> usize {
    if place == "upload.wikimedia.org" {
        4
    } else {
        8
    }
}

/// Whether asking for it without a press is harmless: no key in it, nothing it would do, and no page an agent may never open.
pub(crate) fn may_be_asked(url: &Url) -> bool {
    !looks_like_action(url) && !is_closed(url)
}

const ACTIONS: [&str; 61] = [
    "logout",
    "log-out",
    "log_out",
    "signout",
    "sign-out",
    "sign_out",
    "signoff",
    "sign-off",
    "unsubscribe",
    "unsub",
    "optout",
    "opt-out",
    "opt_out",
    "delete",
    "remove",
    "cancel",
    "confirm",
    "verify",
    "validate",
    "activate",
    "approve",
    "revoke",
    "disconnect",
    "unlink",
    "deactivate",
    "reset-password",
    "resetpassword",
    "reset_password",
    "unfollow",
    "unlike",
    "purchase",
    "checkout",
    "pay",
    "authorize",
    "oauth",
    "callback",
    "redeem",
    "claim",
    "logoff",
    "log-off",
    "log_off",
    "destroy",
    "terminate",
    "deauthorize",
    "unregister",
    "subscribe",
    "accept",
    "decline",
    "reject",
    "rsvp",
    "erase",
    "withdraw",
    "payment",
    "payments",
    "billing",
    "checkouts",
    "2fa",
    "two_factor",
    "checkoutnow",
    "oauth2",
    "webstore",
];
/// These mean it wherever they stand in a part of the path ("doLogout").
const ACTION_PARTS: [&str; 4] = ["logout", "signout", "logoff", "unsubscribe"];
const SECRETS: [&str; 40] = [
    "token",
    "access_token",
    "id_token",
    "refresh_token",
    "auth_token",
    "sig",
    "signature",
    "x-amz-signature",
    "auth",
    "authkey",
    "key",
    "apikey",
    "api_key",
    "api-key",
    "secret",
    "password",
    "passwd",
    "pwd",
    "otp",
    "nonce",
    "session",
    "sessionid",
    "session_id",
    "sid",
    "code",
    "ticket",
    "csrf",
    "csrf_token",
    "hmac",
    "mac",
    "hash",
    "magic",
    "invite",
    "reset",
    "link_token",
    "login_token",
    "x-goog-signature",
    "x-amz-credential",
    "x-amz-security-token",
    "client_secret",
];

/// `text` with its `%41` read, in small letters.
fn read(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut at = 0;
    while at < bytes.len() {
        let escaped = (bytes[at] == b'%')
            .then(|| text.get(at + 1..at + 3))
            .flatten()
            .and_then(|digits| u8::from_str_radix(digits, 16).ok());
        out.push(escaped.unwrap_or(bytes[at]));
        at += if escaped.is_some() { 3 } else { 1 };
    }
    String::from_utf8_lossy(&out).to_lowercase()
}

/// An address that a press would do something with (log out, unsubscribe, spend a token), or that has a key in it.
fn looks_like_action(url: &Url) -> bool {
    let path = read(url.path());
    let is_action = |word: &str| ACTIONS.contains(&word);
    for part in path.split(['/', ';', ',']).filter(|part| !part.is_empty()) {
        if ACTION_PARTS.iter().any(|action| part.contains(action)) {
            return true;
        }
        let word = part.split('.').find(|word| !word.is_empty());
        let word = word.unwrap_or(part);
        // "logout-now", "confirm_email"
        if is_action(word) || word.split(['-', '_']).any(is_action) {
            return true;
        }
    }
    let query = url.query().unwrap_or_default();
    query
        .split('&')
        .filter(|pair| !pair.is_empty())
        .any(|pair| {
            let (name, value) = pair.split_once('=').unwrap_or((pair, ""));
            let (name, value) = (read(name), read(value));
            let names_action = [
                "action", "do", "op", "cmd", "command", "mode", "act", "method",
            ]
            .contains(&name.as_str());
            let does = [
                "logout",
                "signout",
                "unsubscribe",
                "delete",
                "confirm",
                "remove",
                "cancel",
            ]
            .contains(&value.as_str());
            SECRETS.contains(&name.as_str()) || is_action(&name) || (names_action && does)
        })
}

/// Pages no agent may ever open: paying, consenting, an account's security, and stores of apps.
fn is_closed(url: &Url) -> bool {
    const HOSTS: [&str; 6] = [
        "checkout.stripe.com",
        "buy.stripe.com",
        "pay.google.com",
        "appleid.apple.com",
        "chromewebstore.google.com",
        "addons.mozilla.org",
    ];
    const PATHS: [&str; 7] = [
        "/gp/buy/",
        "/settings/security/",
        "/account/security/",
        "/settings/password/",
        "/password/change/",
        "/o/oauth2/",
        "/pay/",
    ];
    const BOTH: [(&str, &str); 3] = [
        ("myaccount.google.com", "/security"),
        ("account.live.com", "/proofs"),
        ("microsoftedge.microsoft.com", "/addons"),
    ];
    let host = host(url);
    let is_of = |whole: &str| {
        host == whole
            || host
                .strip_suffix(whole)
                .is_some_and(|before| before.ends_with('.'))
    };
    let path = read(url.path());
    let parts = path.split('/').map(|part| part.split(';').next());
    let path = format!("{}/", parts.flatten().collect::<Vec<_>>().join("/"));
    HOSTS.into_iter().any(is_of)
        || path.starts_with("/security/")
        || PATHS.iter().any(|closed| path.contains(closed))
        || BOTH
            .iter()
            .any(|(host, start)| is_of(host) && path.starts_with(start))
}

/// Every whole web address in `text`, spelled as [`web_address`] does. (Also in HTML and JSON.)
pub(crate) fn addresses(text: &str) -> impl Iterator<Item = String> {
    use std::sync::LazyLock;
    static ADDRESS: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(r#"(?i)https?://[^\s"'<>()\[\]\\`]+"#).expect("a pattern")
    });
    let plain = text.replace("&amp;", "&").replace("\\/", "/");
    let found: Vec<String> = ADDRESS
        .find_iter(&plain)
        .take(2000)
        .filter_map(|found| {
            let address = found.as_str();
            let address = address.trim_end_matches(['.', ',', ';', ':', '!', '?', '*']);
            Some(web_address(address)?.into())
        })
        .collect();
    found.into_iter()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn url(address: &str) -> Url {
        web_address(address).unwrap_or_else(|| panic!("{address}"))
    }

    #[test]
    fn only_the_open_internet_is_asked() {
        for address in [
            "https://example.com/a.png",
            "http://example.com/a.png",
            "https://1.1.1.1/",
            "https://[2606:4700::1111]/",
        ] {
            assert!(!is_refused(&url(address)), "{address}");
        }
        for address in [
            "http://example.com:8080/a.png",
            "https://me:pass@example.com/",
            "https://me@example.com/",
            "https://localhost/",
            "https://printer/",
            "https://nas.local/",
            "https://NAS.Local./",
            "https://x.home.arpa/",
            "https://127.1/",
            "https://0x7f.1/",
            "https://2130706433/",
            "https://10.0.0.1/",
            "https://100.64.0.1/",
            "https://169.254.169.254/latest",
            "https://172.16.3.4/",
            "https://192.168.1.1/",
            "https://198.18.0.1/",
            "https://224.0.0.1/",
            "https://255.255.255.255/",
            "https://0.0.0.0/",
            "https://[::]/",
            "https://[::1]/",
            "https://[::ffff:10.0.0.1]/",
            "https://[::7f00:1]/",
            "https://[64:ff9b::a00:1]/",
            "https://[2002:a00:1::]/",
            "https://[fc00::1]/",
            "https://[fe80::1]/",
            "https://[fec0::1]/",
            "https://[ff02::1]/",
            "https://[2001:db8::1]/",
            "https://[2001::1]/",
            "https://[100::1]/",
        ] {
            assert!(is_refused(&url(address)), "{address}");
        }
        for address in [
            "file:///a.png",
            "data:image/png;base64,",
            "ftp://example.com/",
            "a.png",
            "https://",
            "javascript:alert(1)",
        ] {
            assert_eq!(web_address(address), None, "{address}");
        }
        assert_eq!(
            web_address(&format!("https://example.com/{}", "a".repeat(LONGEST))),
            None
        );
    }

    #[test]
    fn a_site_is_what_somebody_registered() {
        for (address, is) in [
            ("https://img.shop.example.com/a", "example.com"),
            ("https://WWW.Example.co.uk./a", "example.co.uk"),
            ("https://alice.github.io/a", "alice.github.io"),
            ("https://github.io/", "github.io"),
            ("https://1.2.3.4/", "1.2.3.4"),
        ] {
            assert_eq!(site(&url(address)).as_deref(), Some(is), "{address}");
        }
    }

    #[test]
    fn open_hosts_are_just_these() {
        for address in [
            "https://upload.wikimedia.org/a.jpg",
            "http://i.ytimg.com/vi/x/0.jpg",
            "https://encrypted-tbn0.gstatic.com/images?q=1",
        ] {
            assert!(is_open(&url(address)), "{address}");
        }
        for address in [
            "https://upload.wikimedia.org:8443/a.jpg",
            "https://encrypted-tbn0.gstatic.com/favicon?url=x.example",
            "https://images.unsplash.com/a",
            "https://camo.githubusercontent.com/a",
            "https://wsrv.nl/?url=x",
            "https://upload.wikimedia.org.evil.com/a.jpg",
        ] {
            assert!(!is_open(&url(address)), "{address}");
        }
        let thumb = place(&url("https://thumb.wikimedia.org/a.jpg")).unwrap();
        assert_eq!(
            (thumb.as_str(), most_of(&thumb)),
            ("upload.wikimedia.org", 4)
        );
        assert_eq!(place(&url("https://a.b.shop.com/x")).unwrap(), "shop.com");
    }

    #[test]
    fn what_does_something_or_has_a_key_waits_for_a_press() {
        for address in [
            "https://a.com/photos/cat.png",
            "https://a.com/confirmation-photo.png",
            "https://a.com/x.png?w=300&v=2",
            "https://a.com/payload.png",
            "https://a.com/security.png",
        ] {
            assert!(may_be_asked(&url(address)), "{address}");
        }
        for address in [
            "https://a.com/logout",
            "https://a.com/doLogoutNow.png",
            "https://a.com/%6Cogout",
            "https://a.com/x/confirm_email/1.png",
            "https://a.com/delete.php?id=1",
            "https://a.com/x.png?TOKEN=1",
            "https://a.com/x.png?w=1&%73ig=abc",
            "https://a.com/x.png?action=delete",
            "https://a.com/x.png?subscribe",
            "https://a.com/checkout;id=1/x.png",
            "https://a.com/settings/security",
            "https://a.com/security/keys.png",
            "https://pay.google.com/x.png",
            "https://eu.appleid.apple.com/x.png",
            "https://myaccount.google.com/security/x.png",
        ] {
            assert!(!may_be_asked(&url(address)), "{address}");
        }
    }

    #[test]
    fn addresses_are_found_whole() {
        let page = r#"<img src="https://a.com/1.png?a=1&amp;b=2"> {"u":"https:\/\/b.com\/2.png"}
            (http://c.com/3.png), see https://d.com/4.png. ftp://e.com/5.png"#;
        assert_eq!(
            addresses(page).collect::<Vec<_>>(),
            [
                "https://a.com/1.png?a=1&b=2",
                "https://b.com/2.png",
                "https://c.com/3.png",
                "https://d.com/4.png"
            ]
        );
    }
}
