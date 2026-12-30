//! The machines that the person could connect, while the page for it is open: those on this network that have theirs open too, and their
//! own on Tailscale, also where Aere doesn't answer.

use std::collections::HashSet;
use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

use aere_secure::{clean_kind, clean_name, clean_sign};
use aere_wire::{Nearby, PORTS, Route};
use loft_protocol::{DoorBefore, DoorFound};
use tokio::sync::watch;
use tokio::task::JoinSet;

use crate::net::{self, Lines};
use crate::reach::Found;
use crate::seen::Seen;
use crate::tailscale::{OnNow, is_tailscale_text};

const PAUSE: Duration = Duration::from_secs(10);
/// One that keeps silent.
const ANSWER_TIME: Duration = Duration::from_secs(10);
const MAX_ASKED: usize = 20;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct OnTailscale {
    /// Tailscale's name for it.
    pub name: String,
    /// By which SSH reaches it.
    pub host: Option<String>,
    pub addresses: Vec<IpAddr>,
    /// `None`: Aere doesn't answer there, or its page isn't open.
    pub found: Option<Found>,
}

/// Asks again and again, until it is dropped.
pub(crate) async fn look(lines: Arc<Lines>, to: watch::Sender<Vec<OnTailscale>>) {
    loop {
        let machines = lines.tailscale.own_machines().await;
        let mut asked = JoinSet::new();
        for machine in machines.into_iter().take(MAX_ASKED) {
            asked.spawn(async move {
                let OnNow {
                    name,
                    host,
                    addresses,
                } = machine;
                let asking = tokio::time::timeout(ANSWER_TIME, ask(&addresses)).await;
                OnTailscale {
                    name,
                    host,
                    addresses,
                    found: asking.ok().flatten(),
                }
            });
        }
        let mut all = asked.join_all().await;
        all.sort_by(|a, b| (&a.name, &a.addresses).cmp(&(&b.name, &b.addresses)));
        to.send_if_modified(|old| {
            let is_new = *old != all;
            *old = all;
            is_new
        });
        tokio::time::sleep(PAUSE).await;
    }
}

async fn ask(addresses: &[IpAddr]) -> Option<Found> {
    let address = *addresses.first()?;
    // Somebody else on that machine may have the first port, with an Aere of their own that isn't looking.
    for port in PORTS.take(2) {
        let nearby = net::who_is_at(SocketAddr::new(address, port)).await;
        if let Some(found) = nearby.and_then(|nearby| found(nearby, addresses, port)) {
            return Some(found);
        }
    }
    None
}

fn found(nearby: Nearby, addresses: &[IpAddr], port: u16) -> Option<Found> {
    Some(Found {
        sign: clean_sign(&nearby.sign)?,
        name: clean_name(&nearby.name),
        kind: clean_kind(nearby.kind),
        route: Route {
            addresses: addresses.iter().map(IpAddr::to_string).collect(),
            port,
        },
    })
}

/// Each machine once. `is_known`: this machine's own mark, and those that are connected already.
pub(crate) fn ready(
    seen: &[Seen],
    tailscale: &[OnTailscale],
    is_known: impl Fn(&str) -> bool,
) -> Vec<Found> {
    let near = seen.iter().filter_map(|seen| {
        let (name, kind) = seen.about.clone()?;
        Some(Found {
            name,
            kind,
            sign: seen.sign.clone(),
            route: seen.route.clone(),
        })
    });
    let far = tailscale.iter().filter_map(|one| one.found.clone());
    let mut signs = HashSet::new();
    let mut all: Vec<_> = near
        .chain(far)
        .filter(|one| !is_known(&one.sign) && signs.insert(one.sign.clone()))
        .collect();
    all.sort_by(|a, b| (&a.name, &a.sign).cmp(&(&b.name, &b.sign)));
    all
}

/// Where else the machine with this mark is. Anybody near can say that it is theirs, so what they say hides nothing.
pub(crate) fn ways<'a>(
    sign: &'a str,
    seen: &'a [Seen],
    tailscale: &'a [OnTailscale],
) -> impl Iterator<Item = Route> + 'a {
    let near = seen.iter().filter(move |one| one.sign == sign);
    let far = tailscale.iter().filter_map(|one| one.found.as_ref());
    let far = far.filter(move |one| one.sign == sign);
    let near = near.map(|one| &one.route);
    near.chain(far.map(|one| &one.route)).cloned()
}

/// For the page. One whose Aere doesn't answer is named too, unless it is one of those that do, or `is_there` already. `before`: how it
/// stands with the one with this mark.
pub(crate) fn list(
    ready: &[Found],
    tailscale: &[OnTailscale],
    is_there: impl Fn(&str) -> bool,
    before: impl Fn(&str) -> Option<DoorBefore>,
) -> Vec<DoorFound> {
    let by_ssh = |one: &OnTailscale| {
        let address = || one.addresses.first().map(IpAddr::to_string);
        one.host.clone().or_else(address)
    };
    let of_sign = |sign: &str| {
        let is_it = |one: &&OnTailscale| one.found.as_ref().is_some_and(|it| it.sign == sign);
        tailscale.iter().find(is_it).and_then(by_ssh)
    };
    let named = ready.iter().map(|one| DoorFound {
        address: of_sign(&one.sign),
        sign: Some(one.sign.clone()),
        name: one.name.clone(),
        kind: one.kind.clone(),
        is_over_tailscale: one.route.addresses.iter().all(|it| is_tailscale_text(it)),
        before: before(&one.sign),
    });
    let silent = tailscale.iter().filter(|one| {
        let is_it = |address: &IpAddr| {
            let address = address.to_string();
            is_there(&address) || ready.iter().any(|it| it.route.addresses.contains(&address))
        };
        let is_host = one.host.as_deref().is_some_and(&is_there);
        one.found.is_none() && !is_host && !one.addresses.iter().any(is_it)
    });
    let silent = silent.map(|one| DoorFound {
        sign: None,
        address: by_ssh(one),
        name: one.name.clone(),
        kind: String::new(),
        is_over_tailscale: true,
        before: None,
    });
    named.chain(silent).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn route(address: &str) -> Route {
        Route {
            addresses: vec![address.into()],
            port: PORTS.min().unwrap_or_default(),
        }
    }

    fn seen(sign: &str, name: Option<&str>) -> Seen {
        Seen {
            sign: sign.into(),
            about: name.map(|name| (name.into(), "linux".into())),
            route: route("192.0.2.7"),
        }
    }

    fn on_tailscale(name: &str, address: &str, sign: Option<&str>) -> OnTailscale {
        OnTailscale {
            name: name.into(),
            host: None,
            addresses: vec![address.parse().expect("an address")],
            found: sign.map(|sign| Found {
                name: name.into(),
                kind: "macMini".into(),
                sign: sign.into(),
                route: route(address),
            }),
        }
    }

    #[test]
    fn each_machine_is_named_once_and_the_near_way_is_taken() {
        let near = [
            seen("b", Some("Laptop")),
            seen("c", None),
            seen("own", Some("This one")),
        ];
        let far = [
            on_tailscale("laptop", "100.64.0.1", Some("b")),
            on_tailscale("mini", "100.64.0.2", Some("d")),
            on_tailscale("studio", "100.64.0.3", None),
            on_tailscale("known", "100.64.0.4", None),
        ];
        let ready = ready(&near, &far, |sign| sign == "own");
        let signs: Vec<_> = ready.iter().map(|one| &*one.sign).collect();
        assert_eq!(signs, ["b", "d"]);
        assert_eq!(ready[0].route, route("192.0.2.7"));
        let ended = |sign: &str| (sign == "d").then_some(DoorBefore::Ended);
        let listed = list(&ready, &far, |address| address == "100.64.0.4", ended);
        let how: Vec<_> = (listed.iter())
            .map(|one| (one.is_over_tailscale, one.before))
            .collect();
        let expected = [(false, None), (true, Some(DoorBefore::Ended)), (true, None)];
        assert_eq!(how, expected);
        let listed: Vec<_> = listed
            .iter()
            .map(|one| (&*one.name, one.sign.as_deref()))
            .collect();
        let all = [("Laptop", Some("b")), ("mini", Some("d")), ("studio", None)];
        assert_eq!(listed, all);
    }

    #[test]
    fn whoever_is_near_hides_no_other_way() {
        let near = [seen("b", Some("Laptop")), seen("c", None)];
        let far = [
            on_tailscale("laptop", "100.64.0.1", Some("b")),
            on_tailscale("mini", "100.64.0.2", Some("d")),
            on_tailscale("studio", "100.64.0.3", None),
        ];
        let all = |sign| ways(sign, &near, &far).collect::<Vec<_>>();
        assert_eq!(all("b"), [route("192.0.2.7"), route("100.64.0.1")]);
        assert_eq!(all("d"), [route("100.64.0.2")]);
    }

    #[test]
    fn what_a_machine_says_of_itself_is_cleaned() {
        let nearby = |sign: &str| Nearby {
            name: "Mac\u{202e} mini\n".into(),
            kind: "mac<b>Mini".into(),
            sign: sign.into(),
            addresses: None,
            port: Some(1),
        };
        let address = "100.64.0.1".parse().expect("an address");
        assert_eq!(found(nearby("no sign"), &[address], 47_370), None);
        let found = found(nearby("0123456789ABCDEF"), &[address], 47_371).expect("a machine");
        assert_eq!(found.sign, "0123456789abcdef");
        assert_eq!((&*found.name, &*found.kind), ("Mac mini", "macbMini"));
        assert_eq!((found.route.port, found.route.addresses.len()), (47_371, 1));
    }
}
