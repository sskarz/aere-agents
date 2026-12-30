//! Whose machine it is that comes over Tailscale. Tailscale's own program is asked, only when one comes, and not again and again.

use std::collections::{BTreeMap, HashSet};
use std::net::IpAddr;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde::Deserialize;
use tokio::io::AsyncReadExt as _;
use tokio::sync::Mutex;

/// A machine that is known here doesn't wait long for a Tailscale that keeps silent.
const ANSWER_TIME: Duration = Duration::from_secs(2);
const PAUSE: Duration = Duration::from_secs(30);
const MAX_ANSWER: u64 = 4 * 1024 * 1024;

/// Where Tailscale's program is, if it is there.
pub type FindProgram = Arc<dyn Fn() -> Option<PathBuf> + Send + Sync>;

pub(crate) struct Tailscale {
    program: FindProgram,
    known: Mutex<Option<(Instant, Own)>>,
    answer_time: Duration,
}

impl Tailscale {
    pub fn new(program: FindProgram) -> Self {
        Self {
            program,
            known: Mutex::new(None),
            answer_time: ANSWER_TIME,
        }
    }

    /// The person's own other machines that are on now.
    pub async fn own_machines(&self) -> Vec<OnNow> {
        let asked = tokio::time::timeout(self.answer_time, self.status()).await;
        let own = asked.ok().flatten().map(|status| own(&status));
        own.unwrap_or_default().on_now
    }

    /// Tailscale's name for the machine with this address, if it is the same person's as this one. `here`: the address it came to.
    pub async fn own_machine(&self, there: IpAddr, here: IpAddr) -> Option<String> {
        if !is_tailscale(there) {
            return None;
        }
        // Whoever comes at the same time waits for the same answer.
        let mut known = self.known.lock().await;
        let is_fresh = |(at, _): &&(Instant, Own)| at.elapsed() < PAUSE;
        if known.as_ref().filter(is_fresh).is_none() {
            let asked = tokio::time::timeout(self.answer_time, self.status()).await;
            let own = asked.ok().flatten().map(|status| own(&status));
            *known = Some((Instant::now(), own.unwrap_or_default()));
        }
        let (_, own) = known.as_ref()?;
        // An address of Tailscale's kind may be another network's: only what came in where Tailscale says this machine is.
        own.here
            .contains(&here)
            .then(|| own.others.get(&there).cloned())?
    }

    async fn status(&self) -> Option<Vec<u8>> {
        let find = self.program.clone();
        let program = tokio::task::spawn_blocking(move || find()).await.ok()??;
        let mut child = tokio::process::Command::new(program)
            .args(["status", "--json"])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .ok()?;
        let mut status = Vec::new();
        let answer = child.stdout.take()?;
        answer
            .take(MAX_ANSWER)
            .read_to_end(&mut status)
            .await
            .ok()?;
        Some(status)
    }
}

#[derive(Default)]
struct Own {
    here: HashSet<IpAddr>,
    others: BTreeMap<IpAddr, String>,
    on_now: Vec<OnNow>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct OnNow {
    /// Tailscale's name for it, for the person.
    pub name: String,
    /// By which SSH reaches it.
    pub host: Option<String>,
    pub addresses: Vec<IpAddr>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Status {
    #[serde(default)]
    backend_state: String,
    #[serde(rename = "Self")]
    me: Option<Machine>,
    /// One of them that can't be read is only itself unknown.
    peer: Option<BTreeMap<String, serde_json::Value>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Machine {
    #[serde(rename = "UserID", default)]
    user: i64,
    tags: Option<Vec<String>>,
    #[serde(rename = "TailscaleIPs")]
    addresses: Option<Vec<IpAddr>>,
    #[serde(rename = "DNSName", default)]
    dns_name: String,
    #[serde(default)]
    host_name: String,
    #[serde(default)]
    online: bool,
}

impl Machine {
    /// A machine with a tag belongs to nobody.
    fn person(&self) -> Option<i64> {
        let has_tag = self.tags.as_ref().is_some_and(|tags| !tags.is_empty());
        (self.user != 0 && !has_tag).then_some(self.user)
    }

    fn name(&self) -> String {
        let dns = self.dns_name.split('.').next().unwrap_or_default();
        let name = if dns.is_empty() { &self.host_name } else { dns };
        aere_secure::clean_name(name)
    }

    fn host(&self) -> Option<String> {
        let host = self.dns_name.trim_end_matches('.');
        let is_one = |byte: u8| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'-');
        let is_host = !host.starts_with('-') && host.bytes().all(is_one);
        (is_host && !host.is_empty()).then(|| host.to_owned())
    }
}

fn own(status: &[u8]) -> Own {
    let mut own = Own::default();
    let Ok(status) = serde_json::from_slice::<Status>(status) else {
        return own;
    };
    let me = status.me.filter(|_| status.backend_state == "Running");
    let Some((me, person)) = me.and_then(|me| me.person().map(|person| (me, person))) else {
        return own;
    };
    own.here.extend(me.addresses.into_iter().flatten());
    for machine in status.peer.unwrap_or_default().into_values() {
        let Ok(machine) = serde_json::from_value::<Machine>(machine) else {
            continue;
        };
        if machine.person() == Some(person) {
            let (name, host) = (machine.name(), machine.host());
            let addresses = machine.addresses.unwrap_or_default();
            for address in &addresses {
                own.others.insert(*address, name.clone());
            }
            if machine.online {
                own.on_now.push(OnNow {
                    name,
                    host,
                    addresses,
                });
            }
        }
    }
    own
}

/// The same for what another machine said, where it may be a name.
pub(crate) fn is_tailscale_text(address: &str) -> bool {
    address.ends_with(".ts.net") || address.parse().is_ok_and(is_tailscale)
}

/// One of the addresses that Tailscale gives to machines.
pub(crate) fn is_tailscale(address: IpAddr) -> bool {
    match address {
        IpAddr::V4(it) => it.octets()[0] == 100 && it.octets()[1] & 0b1100_0000 == 64,
        IpAddr::V6(it) => it.segments()[..3] == [0xfd7a, 0x115c, 0xa1e0],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const STATUS: &str = r#"{ "BackendState": "Running",
        "Self": { "UserID": 7, "TailscaleIPs": ["100.64.0.1", "fd7a:115c:a1e0::1"], "DNSName": "here.tail.ts.net." },
        "Peer": {
            "a": { "UserID": 7, "TailscaleIPs": ["100.64.0.2", "fd7a:115c:a1e0::2"], "DNSName": "mini.tail.ts.net.", "HostName": "Mini", "Online": true },
            "b": { "UserID": 8, "TailscaleIPs": ["100.64.0.3"], "HostName": "a friend's", "Online": true },
            "c": { "UserID": 7, "Tags": ["tag:server"], "TailscaleIPs": ["100.64.0.4"], "HostName": "server" },
            "d": { "UserID": "?", "TailscaleIPs": ["100.64.0.5"] },
            "e": { "UserID": 0, "TailscaleIPs": ["100.64.0.6"], "HostName": "nobody's" },
            "f": { "UserID": 7, "TailscaleIPs": ["100.64.0.7"], "HostName": "asleep", "Online": false }
        } }"#;

    fn ip(text: &str) -> IpAddr {
        text.parse().expect("an address")
    }

    #[test]
    fn only_the_persons_own_machines_are_theirs() {
        let own = own(STATUS.as_bytes());
        assert_eq!(own.here.len(), 2);
        let others: Vec<_> = own
            .others
            .iter()
            .map(|(ip, name)| (ip.to_string(), name.as_str()))
            .collect();
        let mini = |ip: &str| (ip.to_owned(), "mini");
        let asleep = ("100.64.0.7".to_owned(), "asleep");
        assert_eq!(
            others,
            [mini("100.64.0.2"), asleep, mini("fd7a:115c:a1e0::2")]
        );
        let addresses = vec![ip("100.64.0.2"), ip("fd7a:115c:a1e0::2")];
        let mini = OnNow {
            name: "mini".into(),
            host: Some("mini.tail.ts.net".into()),
            addresses,
        };
        assert_eq!(own.on_now, [mini]);
    }

    #[test]
    fn a_tailscale_that_is_off_or_answers_nonsense_knows_nobody() {
        for status in [
            STATUS.replace("Running", "Stopped"),
            STATUS.replacen("\"UserID\": 7", "\"UserID\": 0", 1),
            "{}".into(),
            "[".into(),
        ] {
            let own = own(status.as_bytes());
            assert!(own.others.is_empty() && own.here.is_empty(), "{status}");
        }
    }

    #[test]
    fn its_addresses_are_told_from_others() {
        for yes in ["100.64.0.1", "100.127.255.255", "fd7a:115c:a1e0:ab::1"] {
            assert!(is_tailscale(ip(yes)), "{yes}");
        }
        for no in [
            "100.63.0.1",
            "100.128.0.1",
            "192.168.1.2",
            "fd7a:115c:a1e1::1",
            "::1",
        ] {
            assert!(!is_tailscale(ip(no)), "{no}");
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn its_program_is_asked_once_and_only_about_its_own_addresses() {
        let folder = tempfile::tempdir().expect("a folder");
        let (program, runs) = (folder.path().join("tailscale"), folder.path().join("runs"));
        let script = format!(
            "#!/bin/sh\necho \"$@\" >> '{}'\ncat <<'END'\n{STATUS}\nEND\n",
            runs.display()
        );
        loft_config::write_program(&program, script).expect("a program");
        let mut tailscale = Tailscale::new(Arc::new(move || Some(program.clone())));
        tailscale.answer_time = Duration::from_secs(60);
        let (here, mini) = (ip("100.64.0.1"), ip("100.64.0.2"));

        assert_eq!(tailscale.own_machine(ip("192.168.1.2"), here).await, None);
        assert!(!runs.exists());
        assert_eq!(
            tailscale.own_machine(mini, here).await.as_deref(),
            Some("mini")
        );
        assert_eq!(tailscale.own_machine(ip("100.64.0.3"), here).await, None);
        // Came in on another network that uses the same numbers.
        assert_eq!(tailscale.own_machine(mini, ip("100.64.9.9")).await, None);
        let runs = std::fs::read_to_string(runs).expect("it ran");
        assert_eq!(runs, "status --json\n");
    }

    #[tokio::test]
    async fn without_its_program_nobody_is_known() {
        let tailscale = Tailscale::new(Arc::new(|| None));
        let own = tailscale
            .own_machine(ip("100.64.0.2"), ip("100.64.0.1"))
            .await;
        assert_eq!(own, None);
    }
}
