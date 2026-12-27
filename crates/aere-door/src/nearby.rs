//! Where this machine is on its networks, and how devices there find it (Bonjour).

use std::collections::HashMap;
use std::net::IpAddr;

use aere_wire::Nearby;
use mdns_sd::{IfKind, ServiceDaemon, ServiceInfo};

use crate::tailscale::is_tailscale;

const SERVICE: &str = "_aere-direct._tcp.local.";
/// As many as a route may have ([`aere_secure::clean_route`]).
const MAX_ADDRESSES: usize = 8;
const MAX_NUMBERS: usize = 4;
/// Seconds. Whether this machine has other addresses now: nothing tells, so the library looks.
const LOOK_AGAIN: u32 = 60;

/// Of all networks, those on Tailscale last.
pub(crate) fn addresses() -> Vec<IpAddr> {
    let all = if_addrs::get_if_addrs().unwrap_or_default();
    let mut all: Vec<_> = all
        .iter()
        .map(|one| one.ip())
        .filter(|it| is_worth(*it))
        .collect();
    all.sort_by_key(|it| (is_tailscale(*it), it.is_ipv6()));
    all.dedup();
    all
}

/// Another machine may get here with it.
fn is_worth(address: IpAddr) -> bool {
    let is_near = match address {
        IpAddr::V4(it) => it.is_link_local(),
        IpAddr::V6(it) => it.is_unicast_link_local(),
    };
    !(is_near || address.is_loopback() || address.is_unspecified() || address.is_multicast())
}

/// Whether whoever comes from there is on this very machine.
pub fn is_this_machine(address: IpAddr) -> bool {
    let address = address.to_canonical();
    // Without the list nobody can say that it isn't.
    address.is_loopback()
        || if_addrs::get_if_addrs().map_or(true, |all| {
            all.iter().any(|one| one.ip().to_canonical() == address)
        })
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

/// What stands on the network: always the mark of this machine's key, by which those who know it find it, and only while the person has
/// the page open its name.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Notice {
    pub sign: String,
    pub port: u16,
    pub about: Option<Nearby>,
}

impl Notice {
    fn record(&self) -> HashMap<String, String> {
        let Some(about) = &self.about else {
            return HashMap::new();
        };
        // An entry holds 255 bytes with its key.
        let mut end = about.name.len().min(200);
        while !about.name.is_char_boundary(end) {
            end -= 1;
        }
        let numbers = about.addresses.as_deref().unwrap_or_default();
        // "-": Tailscale is off, which is something else than not to say.
        let at = if numbers.is_empty() {
            "-".into()
        } else {
            numbers.join(",")
        };
        let entries = [
            ("name", about.name[..end].to_owned()),
            ("kind", about.kind.clone()),
            ("at", at),
            ("port", self.port.to_string()),
        ];
        entries.map(|(key, value)| (key.to_owned(), value)).into()
    }

    fn service(&self) -> mdns_sd::Result<ServiceInfo> {
        // Not the machine's name: that would be said to the whole network.
        let host = format!("aere-{}.local.", self.sign);
        let info = ServiceInfo::new(SERVICE, &self.sign, &host, (), self.port, self.record())?;
        Ok(info.enable_addr_auto())
    }
}

/// Says it while it is held.
pub(crate) struct Notices {
    daemon: ServiceDaemon,
    said: Notice,
}

impl Notices {
    pub fn say(notice: Notice) -> mdns_sd::Result<Self> {
        let daemon = ServiceDaemon::new()?;
        daemon.set_ip_check_interval(LOOK_AGAIN)?;
        daemon.disable_interface(vec![IfKind::LoopbackV4, IfKind::LoopbackV6])?;
        daemon.register(notice.service()?)?;
        let said = notice;
        Ok(Self { daemon, said })
    }

    pub fn change(&mut self, notice: Notice) -> mdns_sd::Result<()> {
        if self.said != notice {
            self.daemon.register(notice.service()?)?;
            self.said = notice;
        }
        Ok(())
    }
}

impl Drop for Notices {
    fn drop(&mut self) {
        // It says goodbye for all it said, then its thread ends.
        self.daemon.shutdown().ok();
    }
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

    #[test]
    fn this_machine_is_known_by_each_of_its_addresses() {
        for own in ips(&["127.0.0.1", "127.8.8.8", "::1", "::ffff:127.0.0.1"]) {
            assert!(is_this_machine(own), "{own}");
        }
        for own in addresses() {
            assert!(is_this_machine(own), "{own}");
        }
        // Kept for examples: no machine has it.
        assert!(!is_this_machine(ips(&["192.0.2.7"])[0]));
    }

    #[test]
    fn what_the_whole_network_hears_names_the_machine_only_while_the_page_is_open() {
        let mut notice = Notice {
            sign: "0123456789abcdef".into(),
            port: 47370,
            about: None,
        };
        let service = notice.service().expect("a service");
        assert_eq!(service.get_properties().len(), 0);
        assert_eq!(
            service.get_fullname(),
            "0123456789abcdef._aere-direct._tcp.local."
        );

        notice.about = Some(Nearby {
            name: "\u{e9}".repeat(150),
            kind: "linux".into(),
            sign: notice.sign.clone(),
            addresses: Some(Vec::new()),
            port: Some(47370),
        });
        let service = notice.service().expect("a service");
        let said = |key| service.get_property_val_str(key);
        assert_eq!(said("name").map(str::len), Some(200));
        assert_eq!(said("kind"), Some("linux"));
        assert_eq!(said("at"), Some("-"));
        assert_eq!(said("port"), Some("47370"));
    }
}
