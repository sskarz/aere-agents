//! Where this machine is on its networks.

use std::net::{IpAddr, Ipv6Addr};

use if_addrs::{IfAddr, Interface};

use crate::notices::Place;
use crate::tailscale::is_tailscale;

/// As many as a route may have ([`aere_secure::clean_route`]).
const MAX_ADDRESSES: usize = 8;
const MAX_NUMBERS: usize = 4;

/// Of all networks, those on Tailscale last.
pub(crate) fn addresses(all: &[Interface]) -> Vec<IpAddr> {
    let mut all: Vec<_> = all
        .iter()
        .map(|one| one.ip())
        .filter(|it| is_worth(*it))
        .collect();
    all.sort_by_key(|it| (is_tailscale(*it), it.is_ipv6()));
    all.dedup();
    all
}

/// The networks where others can hear it. A line to one other machine, or to Tailscale, carries nothing that is said to all.
pub(crate) fn places(all: &[Interface]) -> Vec<Place> {
    let others = |place: &Interface| -> Vec<Ipv6Addr> {
        let of_it = all.iter().filter(|one| one.name == place.name);
        let of_it = of_it.filter_map(|one| match one.ip() {
            IpAddr::V6(it) if is_worth(it.into()) => Some(it),
            _ => None,
        });
        of_it.take(MAX_ADDRESSES).collect()
    };
    let place = |one: &Interface| match &one.addr {
        IfAddr::V4(it) if is_worth(it.ip.into()) && !one.is_p2p && !is_tailscale(it.ip.into()) => {
            Some(Place {
                address: it.ip,
                mask: it.netmask,
                others: others(one),
            })
        }
        _ => None,
    };
    all.iter().filter_map(place).collect()
}

/// Another machine may get here with it.
pub(crate) fn is_worth(address: IpAddr) -> bool {
    let is_near = match address {
        IpAddr::V4(it) => it.is_link_local(),
        IpAddr::V6(it) => it.is_unicast_link_local(),
    };
    !(is_near || address.is_loopback() || address.is_unspecified() || address.is_multicast())
}

/// Whether whoever comes from there is on this very machine.
pub fn is_this_machine(address: IpAddr) -> bool {
    // Without the list nobody can say that it isn't.
    if_addrs::get_if_addrs().map_or(true, |all| is_among(&all, address))
}

fn is_among(own: &[Interface], address: IpAddr) -> bool {
    let address = address.to_canonical();
    // A connection to no address at all goes to this machine as well.
    address.is_loopback()
        || address.is_unspecified()
        || own.iter().any(|one| one.ip().to_canonical() == address)
}

/// The best ones first, and Tailscale's among them.
pub(crate) fn route(addresses: &[IpAddr]) -> Vec<String> {
    let (far, near): (Vec<IpAddr>, Vec<_>) = addresses.iter().partition(|it| is_tailscale(**it));
    let far = &far[..far.len().min(MAX_ADDRESSES / 2)];
    let near = near.iter().take(MAX_ADDRESSES - far.len());
    near.chain(far).map(IpAddr::to_string).collect()
}

/// This machine's own on Tailscale.
pub(crate) fn numbers(addresses: &[IpAddr]) -> Vec<String> {
    let numbers = addresses.iter().filter(|it| is_tailscale(**it));
    numbers.take(MAX_NUMBERS).map(IpAddr::to_string).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ips(all: &[&str]) -> Vec<IpAddr> {
        all.iter()
            .map(|it| it.parse().expect("an address"))
            .collect()
    }

    #[test]
    fn a_route_has_room_for_tailscale() {
        let near: Vec<_> = (1..12).map(|n| format!("192.168.1.{n}")).collect();
        let mut all = ips(&near.iter().map(String::as_str).collect::<Vec<_>>());
        all.extend(ips(&["100.64.0.1", "fd7a:115c:a1e0::1"]));
        let route = route(&all);
        assert_eq!(route.len(), MAX_ADDRESSES);
        assert_eq!(route[..2], ["192.168.1.1", "192.168.1.2"]);
        assert_eq!(route[6..], ["100.64.0.1", "fd7a:115c:a1e0::1"]);
        assert_eq!(numbers(&all), ["100.64.0.1", "fd7a:115c:a1e0::1"]);
    }

    fn interface(name: &str, address: &str) -> Interface {
        let addr = match address.parse().expect("an address") {
            IpAddr::V4(ip) => IfAddr::V4(if_addrs::Ifv4Addr {
                ip,
                netmask: [255, 255, 255, 0].into(),
                prefixlen: 24,
                broadcast: None,
            }),
            IpAddr::V6(ip) => IfAddr::V6(if_addrs::Ifv6Addr {
                ip,
                netmask: std::net::Ipv6Addr::UNSPECIFIED,
                prefixlen: 64,
                broadcast: None,
            }),
        };
        Interface {
            name: name.to_owned(),
            addr,
            index: None,
            oper_status: if_addrs::IfOperStatus::Up,
            is_p2p: name == "tail",
            #[cfg(windows)]
            adapter_name: String::new(),
        }
    }

    #[test]
    fn this_machine_is_known_by_each_of_its_addresses() {
        let own = [
            interface("lo", "127.0.0.1"),
            interface("lan", "198.51.100.7"),
            interface("lan", "2001:db8::7"),
        ];
        for one in ips(&[
            "127.0.0.1",
            "127.8.8.8",
            "::1",
            "::ffff:127.0.0.1",
            "198.51.100.7",
            "::ffff:198.51.100.7",
            "2001:db8::7",
        ]) {
            assert!(is_among(&own, one), "{one}");
        }
        for one in ips(&["198.51.100.8", "2001:db8::8"]) {
            assert!(!is_among(&own, one), "{one}");
        }
        for one in ips(&["127.0.0.1", "::1", "0.0.0.0", "::", "::ffff:0.0.0.0"]) {
            assert!(is_this_machine(one), "{one}");
        }
    }

    #[test]
    fn it_is_said_where_others_can_hear_it() {
        let all = [
            interface("lo", "127.0.0.1"),
            interface("lan", "192.168.1.7"),
            interface("lan", "2001:db8::7"),
            interface("lan", "fe80::7"),
            interface("tail", "100.64.0.1"),
            interface("tail", "fd7a:115c:a1e0::1"),
        ];
        let expected = Place {
            address: [192, 168, 1, 7].into(),
            mask: [255, 255, 255, 0].into(),
            others: vec!["2001:db8::7".parse().expect("an address")],
        };
        assert_eq!(places(&all), [expected]);
        let all = addresses(&all);
        let numbers = [
            "192.168.1.7",
            "2001:db8::7",
            "100.64.0.1",
            "fd7a:115c:a1e0::1",
        ];
        assert_eq!(all, ips(&numbers));
    }
}
