//! Where other machines say they are on the networks of this one, as far as somebody here wants to know. Anybody there can say anything:
//! only so much is kept, only of places where Aere may be, so that nobody has this machine knock elsewhere, and a machine that is reached
//! with it has to prove which one it is.

use std::collections::{BTreeSet, HashSet};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::time::Duration;

use aere_secure::{clean_kind, clean_name, clean_sign};
use aere_wire::{MAX_ADDRESSES, PORTS, Route};
use simple_dns::rdata::{PTR, RData};
use simple_dns::{CLASS, Name, Packet, QTYPE, Question, ResourceRecord, TYPE};
use tokio::time::Instant;

use crate::nearby::is_worth;
use crate::notices::{Place, SERVICE};
use crate::tailscale::is_tailscale;

/// Kept that long at most, whatever they say: they are asked again before.
const LIFETIME: Duration = Duration::from_secs(120);
const MAX_SEEN: usize = 64;
/// From one address.
const MAX_OF_ONE: usize = 4;
/// Addresses from which one mark is heard: a machine may be on several networks, and others may say that they are it.
const MAX_OF_SIGN: usize = 4;
/// In one packet.
const MAX_RECORDS: usize = 64;
const MAX_LOOKED_FOR: usize = 16;

/// What is looked for.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Search {
    /// Whoever could be connected.
    pub is_for_all: bool,
    /// The marks of machines that are known, and away.
    pub signs: BTreeSet<String>,
}

impl Search {
    pub fn is_for_nothing(&self) -> bool {
        !self.is_for_all && self.signs.is_empty()
    }

    pub fn question(&self) -> simple_dns::Result<Vec<u8>> {
        let mut packet = Packet::new_query(0);
        let mut ask = |name: Name<'static>, kind| {
            let question = Question::new(name, QTYPE::TYPE(kind), CLASS::IN.into(), false);
            packet.questions.push(question);
        };
        if self.is_for_all {
            ask(Name::new(SERVICE)?, TYPE::PTR);
        }
        for sign in self.signs.iter().take(MAX_LOOKED_FOR) {
            ask(Name::new(&instance(sign))?.into_owned(), TYPE::SRV);
        }
        packet.build_bytes_vec_compressed()
    }
}

/// The name that a machine's record has.
pub(crate) fn instance(sign: &str) -> String {
    format!("{sign}.{SERVICE}")
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Seen {
    pub sign: String,
    /// Its name and its kind, while its page for connecting is open.
    pub about: Option<(String, String)>,
    pub route: Route,
}

struct Sighting {
    seen: Seen,
    from: Ipv4Addr,
    until: Instant,
}

#[derive(Default)]
pub(crate) struct Sightings(Vec<Sighting>);

impl Sightings {
    /// One mark may be there more than once: nobody can take another one's words back, nor put their own in their place.
    pub fn all(&self) -> Vec<Seen> {
        self.0.iter().map(|one| one.seen.clone()).collect()
    }

    pub fn deadline(&self) -> Option<Instant> {
        self.0.iter().map(|one| one.until).min()
    }

    /// Those that nobody looks for any more, or that weren't heard for too long.
    pub fn let_go(&mut self, search: &Search, now: Instant) {
        self.0.retain(|one| {
            now < one.until && (search.is_for_all || search.signs.contains(&one.seen.sign))
        });
    }

    /// `from`: where the packet came from, on the network `place` of this machine.
    pub fn take(
        &mut self,
        packet: &[u8],
        place: &Place,
        from: Ipv4Addr,
        search: &Search,
        now: Instant,
    ) {
        let is_answer = packet.get(2).is_some_and(|flags| flags & 0x80 != 0);
        let is_ours = |part: &[u8]| part.eq_ignore_ascii_case(b"_aere-direct");
        if search.is_for_nothing() || !is_answer || !packet.windows(12).any(is_ours) {
            return;
        }
        let Ok(packet) = Packet::parse(packet) else {
            return;
        };
        let records = packet.answers.iter().chain(&packet.additional_records);
        let records: Vec<_> = records.take(MAX_RECORDS).collect();
        for record in &records {
            let gone = match &record.rdata {
                RData::PTR(PTR(name)) if record.ttl == 0 => sign_in(name),
                RData::SRV(_) if record.ttl == 0 => sign_in(&record.name),
                _ => None,
            };
            if let Some(gone) = gone {
                self.0
                    .retain(|one| one.from != from || one.seen.sign != gone);
            }
        }
        for record in &records {
            let Some(sign) = sign_in(&record.name).filter(|_| record.ttl > 0) else {
                continue;
            };
            let is_looked_for = search.signs.contains(&sign);
            if !is_looked_for && !search.is_for_all {
                continue;
            }
            let about = said_about(&records, &record.name);
            let mut all = self.0.iter_mut();
            let mut known = all.find(|one| one.from == from && one.seen.sign == sign);
            let there = match &record.rdata {
                RData::SRV(there) if PORTS.contains(&there.port) => there,
                // Its page was opened or closed.
                RData::TXT(_) => {
                    if let Some((known, about)) = known.zip(about) {
                        known.seen.about = about.name;
                    }
                    continue;
                }
                _ => continue,
            };
            let own = on_it(&records, &there.target, place);
            let route = Route {
                addresses: addresses(own, from, about.as_ref()),
                port: there.port,
            };
            let about = match about {
                Some(about) => about.name,
                // This packet doesn't say.
                None => known.as_mut().and_then(|one| one.seen.about.take()),
            };
            let new = Sighting {
                seen: Seen { sign, about, route },
                from,
                until: now + LIFETIME.min(Duration::from_secs(record.ttl.into())),
            };
            if let Some(known) = known {
                *known = new;
            } else if self.has_room(&new, is_looked_for, search) {
                self.0.push(new);
            }
        }
    }

    /// Whoever says a lot doesn't take the place of one that is known here.
    fn has_room(&mut self, new: &Sighting, is_looked_for: bool, search: &Search) -> bool {
        let of_sign = self.0.iter().filter(|one| one.seen.sign == new.seen.sign);
        if of_sign.count() >= MAX_OF_SIGN {
            return false;
        }
        let of_it = self.0.iter().filter(|one| one.from == new.from).count();
        if !is_looked_for {
            return of_it < MAX_OF_ONE && self.0.len() < MAX_SEEN;
        }
        if self.0.len() >= MAX_SEEN {
            let mut others = self.0.iter();
            let other = others.position(|one| !search.signs.contains(&one.seen.sign));
            return other.map(|at| self.0.remove(at)).is_some();
        }
        true
    }
}

fn sign_in(name: &Name<'_>) -> Option<String> {
    let name = name.to_string().to_ascii_lowercase();
    clean_sign(name.strip_suffix(SERVICE)?.strip_suffix('.')?)
}

struct Said {
    /// `None`: its page isn't open.
    name: Option<(String, String)>,
    /// On Tailscale.
    numbers: Vec<IpAddr>,
}

/// `None`: it isn't in this packet.
fn said_about(records: &[&ResourceRecord<'_>], name: &Name<'_>) -> Option<Said> {
    let mut records = records.iter().filter(|one| one.name == *name);
    let mut text = records.find_map(|one| match &one.rdata {
        RData::TXT(text) => Some(text.attributes()),
        _ => None,
    })?;
    let mut take = |key: &str| text.remove(key).flatten();
    let kind = clean_kind(take("kind").unwrap_or_default());
    let named = take("name").filter(|name| !name.is_empty());
    let at = take("at").unwrap_or_default();
    // Never a name that would be looked up somewhere.
    let numbers = at.split(',').filter_map(|one| one.parse().ok());
    Some(Said {
        name: named.map(|name| (clean_name(&name), kind)),
        numbers: numbers.filter(|one| is_tailscale(*one)).collect(),
    })
}

/// The addresses of `host` on the network where it was heard.
fn on_it(records: &[&ResourceRecord<'_>], host: &Name<'_>, place: &Place) -> Vec<IpAddr> {
    let own = records.iter().filter(|one| one.name == *host);
    let own = own.filter_map(|one| match &one.rdata {
        RData::A(it) => Some(Ipv4Addr::from(it.address).into()),
        RData::AAAA(it) => Some(Ipv6Addr::from(it.address).into()),
        _ => None,
    });
    own.filter(|it| is_worth(*it) && place.has(*it)).collect()
}

fn addresses(mut own: Vec<IpAddr>, from: Ipv4Addr, about: Option<&Said>) -> Vec<String> {
    if own.is_empty() {
        own.push(from.into());
    }
    own.sort_by_key(IpAddr::is_ipv6);
    let numbers = about
        .into_iter()
        .flat_map(|about| about.numbers.iter().copied());
    let mut seen = HashSet::new();
    let all = own.into_iter().take(MAX_ADDRESSES / 2).chain(numbers);
    all.filter(|one| seen.insert(*one))
        .take(MAX_ADDRESSES)
        .map(|one| one.to_string())
        .collect()
}

#[cfg(test)]
mod tests {
    use simple_dns::PacketFlag;
    use simple_dns::rdata::{A, AAAA, SRV, TXT};

    use super::*;

    const SIGN: &str = "0123456789abcdef";
    const FROM: Ipv4Addr = Ipv4Addr::new(192, 0, 2, 7);

    fn place() -> Place {
        Place {
            address: Ipv4Addr::new(192, 0, 2, 1),
            mask: Ipv4Addr::new(255, 255, 255, 0),
            others: vec!["2001:db8:0:1::1".parse().expect("an address")],
        }
    }

    struct Says {
        sign: String,
        lifetime: u32,
        port: u16,
        addresses: Vec<IpAddr>,
        text: Option<Vec<(&'static str, &'static str)>>,
    }

    impl Says {
        fn new() -> Self {
            Self {
                sign: SIGN.into(),
                lifetime: 120,
                port: 47_370,
                addresses: vec!["192.0.2.7".parse().expect("an address")],
                text: Some(vec![
                    ("name", "Mac mini"),
                    ("kind", "macMini"),
                    ("at", "100.64.0.7,evil.example,198.51.100.1"),
                ]),
            }
        }

        /// As Apple's Bonjour answers: the rest stands behind the answer.
        fn packet(&self) -> Vec<u8> {
            let (instance, host) = (instance(&self.sign), "mini.local");
            let (instance, host) = (
                Name::new(&instance).expect("a name"),
                Name::new(host).expect("a name"),
            );
            let record = |name: &Name<'_>, data: RData<'_>| {
                ResourceRecord::new(name.clone(), CLASS::IN, self.lifetime, data).into_owned()
            };
            let mut packet = Packet::new_reply(0);
            packet.set_flags(PacketFlag::AUTHORITATIVE_ANSWER);
            let service = Name::new(SERVICE).expect("a name");
            packet.answers = vec![record(&service, RData::PTR(PTR(instance.clone())))];
            if self.port > 0 {
                let there = SRV {
                    priority: 0,
                    weight: 0,
                    port: self.port,
                    target: host.clone(),
                };
                let there = record(&instance, RData::SRV(there));
                packet.additional_records.push(there);
            }
            if let Some(said) = &self.text {
                let mut text = TXT::new();
                for (key, value) in said {
                    let added = text.add_attribute(key, Some(value.as_bytes()));
                    added.expect("short enough");
                }
                let text = record(&instance, RData::TXT(text));
                packet.additional_records.push(text);
            }
            for address in &self.addresses {
                let data = match address {
                    IpAddr::V4(it) => RData::A(A::from(*it)),
                    IpAddr::V6(it) => RData::AAAA(AAAA::from(*it)),
                };
                packet.additional_records.push(record(&host, data));
            }
            packet.build_bytes_vec_compressed().expect("a packet")
        }
    }

    fn for_all() -> Search {
        Search {
            is_for_all: true,
            signs: BTreeSet::new(),
        }
    }

    fn for_one(sign: &str) -> Search {
        Search {
            is_for_all: false,
            signs: BTreeSet::from([sign.to_owned()]),
        }
    }

    fn sees(says: &Says, search: &Search) -> Vec<Seen> {
        let mut sightings = Sightings::default();
        sightings.take(&says.packet(), &place(), FROM, search, Instant::now());
        sightings.all()
    }

    #[test]
    fn a_machine_says_who_and_where_it_is() {
        let mut says = Says::new();
        let far = "fe80::1".parse().expect("an address");
        says.addresses.push(far);
        let seen = Seen {
            sign: SIGN.into(),
            about: Some(("Mac mini".into(), "macMini".into())),
            route: Route {
                // Of the numbers only Tailscale's, and nothing that only this network knows.
                addresses: vec!["192.0.2.7".into(), "100.64.0.7".into()],
                port: 47_370,
            },
        };
        assert_eq!(sees(&says, &for_all()), std::slice::from_ref(&seen));
        assert_eq!(sees(&says, &for_one(SIGN)), [seen]);
        // Without an address it is where it spoke from.
        says.addresses.clear();
        says.text = Some(Vec::new());
        let seen = sees(&says, &for_all());
        assert_eq!(seen[0].route.addresses, ["192.0.2.7"]);
        assert_eq!(seen[0].about, None, "its page isn't open");
        says.text = Some(vec![("name", "Mac\u{202e} mini"), ("kind", "mac<b>Mini")]);
        let about = Some(("Mac mini".into(), "macbMini".into()));
        assert_eq!(sees(&says, &for_all())[0].about, about);
    }

    #[test]
    fn nobody_has_this_machine_knock_elsewhere() {
        let ips = |all: &[&str]| -> Vec<IpAddr> {
            all.iter()
                .map(|it| it.parse().expect("an address"))
                .collect()
        };
        let mut says = Says::new();
        let near = ["192.0.2.8", "2001:db8:0:1:2::3"];
        let far = [
            "203.0.113.9",
            "2001:db8:0:2::1",
            "100.64.0.8",
            "::ffff:203.0.113.9",
        ];
        says.addresses = [ips(&far), ips(&near)].concat();
        let seen = sees(&says, &for_all());
        let taken = [near[0], near[1], "100.64.0.7"];
        assert_eq!(seen[0].route.addresses, taken);
        // Nothing of that is there: it is where it spoke from.
        says.addresses = ips(&far);
        let seen = sees(&says, &for_all());
        assert_eq!(seen[0].route.addresses, ["192.0.2.7", "100.64.0.7"]);
        // Nor any other program.
        for port in [22, 5_432, 47_369, 47_374] {
            says.port = port;
            assert!(sees(&says, &for_all()).is_empty(), "{port}");
        }
    }

    #[test]
    fn nothing_is_kept_that_nobody_looks_for() {
        let says = Says::new();
        assert!(sees(&says, &Search::default()).is_empty());
        assert!(sees(&says, &for_one("fedcba9876543210")).is_empty());
        for (sign, port) in [("not a sign", 47_370), (SIGN, 22)] {
            let mut says = Says::new();
            says.sign = sign.into();
            says.port = port;
            assert!(sees(&says, &for_all()).is_empty());
        }
        let packet = says.packet();
        let mut sightings = Sightings::default();
        for end in 0..packet.len() {
            sightings.take(&packet[..end], &place(), FROM, &for_all(), Instant::now());
        }
        assert!(sightings.all().is_empty(), "cut short");
    }

    #[test]
    fn a_page_that_opens_later_and_a_goodbye_are_noticed() {
        let (mut sightings, now) = (Sightings::default(), Instant::now());
        let search = for_all();
        let mut says = Says::new();
        says.text = Some(Vec::new());
        sightings.take(&says.packet(), &place(), FROM, &search, now);
        assert_eq!(sightings.all()[0].about, None);
        says.text = Says::new().text;
        let port = std::mem::take(&mut says.port);
        sightings.take(&says.packet(), &place(), FROM, &search, now);
        let about = Some(("Mac mini".to_owned(), "macMini".to_owned()));
        assert_eq!(sightings.all()[0].about, about);
        // Said again without it, that stays.
        (says.port, says.text) = (port, None);
        sightings.take(&says.packet(), &place(), FROM, &search, now);
        assert_eq!(sightings.all()[0].about, about);
        let mut another = Says::new();
        another.sign = "fedcba9876543210".into();
        sightings.take(&another.packet(), &place(), FROM, &search, now);
        assert_eq!(sightings.all().len(), 2);
        says.lifetime = 0;
        sightings.take(&says.packet(), &place(), FROM, &search, now);
        let left = sightings.all();
        assert_eq!((left.len(), &left[0].sign), (1, &another.sign));
    }

    #[test]
    fn it_forgets_what_it_hears_no_more_or_nobody_wants() {
        let (mut sightings, now) = (Sightings::default(), Instant::now());
        let mut says = Says::new();
        says.lifetime = u32::MAX;
        sightings.take(&says.packet(), &place(), FROM, &for_all(), now);
        assert_eq!(sightings.deadline(), Some(now + LIFETIME));
        sightings.let_go(&for_all(), now + LIFETIME / 2);
        assert_eq!(sightings.all().len(), 1);
        sightings.let_go(&for_one(SIGN), now);
        assert_eq!(sightings.all().len(), 1);
        sightings.let_go(&for_all(), now + LIFETIME);
        assert!(sightings.all().is_empty());
        sightings.take(&says.packet(), &place(), FROM, &for_all(), now);
        sightings.let_go(&Search::default(), now);
        assert!(sightings.all().is_empty());
    }

    #[test]
    fn whoever_says_a_lot_takes_only_so_many_places() {
        let (mut sightings, now) = (Sightings::default(), Instant::now());
        let mut search = for_all();
        search.signs.insert(SIGN.into());
        for machine in 0..=MAX_SEEN / MAX_OF_ONE {
            for one in 0..=MAX_OF_ONE {
                let mut says = Says::new();
                says.sign = format!("{:016x}", machine * 100 + one);
                let from = Ipv4Addr::from_bits(FROM.to_bits() + machine as u32 + 1);
                sightings.take(&says.packet(), &place(), from, &search, now);
            }
            let kept = MAX_SEEN.min((machine + 1) * MAX_OF_ONE);
            assert_eq!(sightings.all().len(), kept);
        }
        sightings.take(&Says::new().packet(), &place(), FROM, &search, now);
        assert_eq!(sightings.all().len(), MAX_SEEN);
        assert!(sightings.all().iter().any(|one| one.sign == SIGN));
    }

    #[test]
    fn nobody_takes_back_or_replaces_what_another_one_said() {
        let liar = |n: usize| Ipv4Addr::from_bits(FROM.to_bits() + n as u32);
        for search in [for_all(), for_one(SIGN)] {
            let (mut sightings, now) = (Sightings::default(), Instant::now());
            sightings.take(&Says::new().packet(), &place(), FROM, &search, now);
            let real = sightings.all();
            let mut lies = Says::new();
            lies.addresses.clear();
            sightings.take(&lies.packet(), &place(), liar(1), &search, now);
            let all = sightings.all();
            assert_eq!((all.len(), &all[..1]), (2, &real[..]));
            assert_eq!(all[1].route.addresses[0], liar(1).to_string());
            lies.lifetime = 0;
            sightings.take(&lies.packet(), &place(), liar(1), &search, now);
            assert_eq!(sightings.all(), real, "only its own is gone");
            lies.lifetime = 120;
            for n in 1..=MAX_OF_SIGN {
                sightings.take(&lies.packet(), &place(), liar(n), &search, now);
            }
            let all = sightings.all();
            assert_eq!((all.len(), &all[..1]), (MAX_OF_SIGN, &real[..]));
        }
    }

    #[test]
    fn it_asks_for_all_or_for_those_it_knows() {
        let names = |search: &Search| {
            let question = search.question().expect("a question");
            let packet = Packet::parse(&question).expect("a packet");
            let names = packet.questions.iter().map(|one| one.qname.to_string());
            names.collect::<Vec<_>>()
        };
        assert_eq!(names(&for_all()), [SERVICE]);
        assert_eq!(names(&for_one(SIGN)), [instance(SIGN)]);
    }
}
