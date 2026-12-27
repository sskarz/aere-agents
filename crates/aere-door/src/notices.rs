//! Says on the networks of this machine where it is, as Bonjour does (multicast DNS, RFC 6762), answers those who ask for that, and asks
//! where others are while somebody here wants to know. What others say otherwise is not kept: a library that collects it would grow with
//! all that anybody on the network sends.

use std::collections::HashMap;
use std::io;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::time::Duration;

use aere_wire::Nearby;
use simple_dns::rdata::{A, AAAA, PTR, RData, SRV, TXT};
use simple_dns::{CLASS, Name, Packet, PacketFlag, QTYPE, ResourceRecord, TYPE};
use socket2::{Domain, Protocol, Socket, Type};
use tokio::net::UdpSocket;
use tokio::sync::watch;
use tokio::task::JoinHandle;
use tokio::time::{Instant, sleep_until};

use crate::seen::{Doubts, Search, Seen, Sightings, instance};

pub(crate) const SERVICE: &str = "_aere-direct._tcp.local";
const GROUP: Ipv4Addr = Ipv4Addr::new(224, 0, 0, 251);
const PORT: u16 = 5353;
/// Seconds that others may keep what they heard. A machine that went without a goodbye is forgotten after that.
const LIFETIME: u32 = 120;
/// Not the same more often than that, however many ask.
const PAUSE: Duration = Duration::from_secs(1);
/// Between two questions: three times as long each time, up to this.
const MAX_PAUSE: Duration = Duration::from_secs(60);
const LEAVE_TIME: Duration = Duration::from_secs(1);
/// A question fits in it. What is longer isn't read to its end, and so isn't one.
const MAX_QUESTION: usize = 1_500;
const MAX_QUESTIONS: u16 = 32;
const WSAEMSGSIZE: i32 = 10_040;

/// What stands on the network: always the mark of this machine's key, by which those who know it find it, and only while the person has
/// the page open its name.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Notice {
    pub sign: String,
    pub port: u16,
    pub about: Option<Nearby>,
    pub places: Vec<Place>,
}

/// One network that this machine is on.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Place {
    pub address: Ipv4Addr,
    pub mask: Ipv4Addr,
    pub others: Vec<Ipv6Addr>,
}

impl Place {
    pub fn has(&self, address: IpAddr) -> bool {
        match address {
            IpAddr::V4(it) => {
                let mask = self.mask.to_bits();
                it.to_bits() & mask == self.address.to_bits() & mask
            }
            // The first half says which network it is.
            IpAddr::V6(it) => {
                let network = |it: &Ipv6Addr| it.to_bits() >> 64;
                self.others.iter().any(|own| network(own) == network(&it))
            }
        }
    }
}

impl Notice {
    pub fn new(about: Nearby, port: u16, places: Vec<Place>, is_looking: bool) -> Self {
        Self {
            sign: about.sign.clone(),
            port,
            about: is_looking.then_some(about),
            places,
        }
    }

    fn instance(&self) -> String {
        instance(&self.sign)
    }

    /// Not the machine's name: that would be said to the whole network.
    fn host(&self) -> String {
        format!("aere-{}.local", self.sign)
    }

    fn text(&self) -> Vec<(&'static str, String)> {
        let Some(about) = &self.about else {
            return Vec::new();
        };
        let numbers = about.addresses.as_deref().unwrap_or_default();
        // "-": Tailscale is off, which is something else than not to say.
        let at = if numbers.is_empty() {
            "-".into()
        } else {
            numbers.join(",")
        };
        vec![
            // An entry holds 255 bytes with its key.
            (
                "name",
                about.name[..about.name.floor_char_boundary(200)].to_owned(),
            ),
            ("kind", about.kind.clone()),
            ("at", at),
            ("port", self.port.to_string()),
        ]
    }

    /// All of it, for one network. `lifetime: 0`: goodbye.
    fn message(&self, place: &Place, lifetime: u32) -> simple_dns::Result<Vec<u8>> {
        let (instance, host) = (self.instance(), self.host());
        let (service, instance, host) = (
            Name::new(SERVICE)?,
            Name::new(&instance)?,
            Name::new(&host)?,
        );
        let mut text = TXT::new();
        for (key, value) in self.text() {
            text.add_attribute(key, Some(value.as_bytes()))?;
        }
        if self.about.is_none() {
            // One entry there has to be.
            text.add_string("")?;
        }
        let to = SRV {
            priority: 0,
            weight: 0,
            port: self.port,
            target: host.clone(),
        };
        // It is the only one with these names, so what others kept of them is old.
        let own = |name: &Name<'_>, data| {
            let record = ResourceRecord::new(name.clone(), CLASS::IN, lifetime, data);
            record.with_cache_flush(true).into_owned()
        };
        let mut packet = Packet::new_reply(0);
        packet.set_flags(PacketFlag::AUTHORITATIVE_ANSWER);
        packet.answers = vec![
            ResourceRecord::new(
                service,
                CLASS::IN,
                lifetime,
                RData::PTR(PTR(instance.clone())),
            ),
            own(&instance, RData::SRV(to)),
            own(&instance, RData::TXT(text)),
            own(&host, RData::A(A::from(place.address))),
        ];
        let others = place.others.iter();
        let others = others.map(|it| own(&host, RData::AAAA(AAAA::from(*it))));
        packet.answers.extend(others);
        packet.build_bytes_vec_compressed()
    }

    /// Whether somebody wants to know it, and doesn't yet.
    fn is_asked_for(&self, packet: &[u8]) -> bool {
        // Most of what is said there are answers, and questions about others. They cost nothing here.
        let count = |at: usize| Some(u16::from_be_bytes([*packet.get(at)?, *packet.get(at + 1)?]));
        let is_question = packet.get(2).is_some_and(|flags| flags & 0x80 == 0);
        if !is_question || !count(4).is_some_and(|count| (1..=MAX_QUESTIONS).contains(&count)) {
            return false;
        }
        let is_ours = |part: &[u8]| part.eq_ignore_ascii_case(b"aere-");
        if !packet.windows(5).any(is_ours) {
            return false;
        }
        let Ok(packet) = Packet::parse(packet) else {
            return false;
        };
        let (instance, host) = (self.instance(), self.host());
        let names = (Name::new(SERVICE), Name::new(&instance), Name::new(&host));
        let (Ok(service), Ok(instance), Ok(host)) = names else {
            return false;
        };
        let is_known = packet.answers.iter().any(|known| {
            known.ttl > LIFETIME / 2
                && matches!(&known.rdata, RData::PTR(PTR(name)) if *name == instance)
        });
        packet.questions.iter().any(|question| {
            let is = |types: &[TYPE]| {
                let mut types = types.iter();
                question.qtype == QTYPE::ANY || types.any(|one| question.qtype == QTYPE::TYPE(*one))
            };
            question.qname == service && is(&[TYPE::PTR]) && !is_known
                || question.qname == instance && is(&[TYPE::SRV, TYPE::TXT])
                || question.qname == host && is(&[TYPE::A, TYPE::AAAA])
        })
    }
}

/// Says it while it is held.
pub(crate) struct Notices {
    notice: watch::Sender<Notice>,
    search: watch::Sender<Search>,
    seen: watch::Receiver<Vec<Seen>>,
    task: JoinHandle<()>,
}

impl Notices {
    pub fn say(notice: Notice, doubts: Doubts) -> io::Result<Self> {
        // On Linux what comes for this machine alone goes to one of those who have the port: to the system's own, then.
        let own = match cfg!(target_os = "linux") {
            true => GROUP,
            false => Ipv4Addr::UNSPECIFIED,
        };
        let socket = open((own, PORT).into())?;
        Ok(Self::say_on(socket, (GROUP, PORT).into(), notice, doubts))
    }

    fn say_on(socket: UdpSocket, to: SocketAddr, notice: Notice, doubts: Doubts) -> Self {
        let (notice, changes) = watch::channel(notice);
        let (search, searches) = watch::channel(Search::default());
        let (sees, seen) = watch::channel(Vec::new());
        let task = tokio::spawn(run(Line { socket, to }, changes, searches, sees, doubts));
        Self {
            notice,
            search,
            seen,
            task,
        }
    }

    pub fn look_for(&self, search: Search) {
        self.search.send_if_modified(|old| {
            let is_new = *old != search;
            *old = search;
            is_new
        });
    }

    pub fn seen(&self) -> watch::Receiver<Vec<Seen>> {
        self.seen.clone()
    }

    pub fn change(&self, notice: Notice) {
        self.notice.send_if_modified(|said| {
            let is_new = *said != notice;
            *said = notice;
            is_new
        });
    }

    /// Dropped it says goodbye as well, if the program goes on for a moment.
    pub async fn stop(self) {
        drop(self.notice);
        tokio::time::timeout(LEAVE_TIME, self.task).await.ok();
    }
}

fn open(own: SocketAddr) -> io::Result<UdpSocket> {
    let socket = Socket::new(Domain::IPV4, Type::DGRAM, Some(Protocol::UDP))?;
    // The system's own Bonjour has the same port, and lets others have it too.
    socket.set_reuse_address(true)?;
    #[cfg(unix)]
    socket.set_reuse_port(true)?;
    // Others take what comes from farther away for somebody else's.
    socket.set_multicast_ttl_v4(255)?;
    socket.set_nonblocking(true)?;
    socket.bind(&own.into())?;
    UdpSocket::from_std(socket.into())
}

struct Line {
    socket: UdpSocket,
    to: SocketAddr,
}

impl Line {
    async fn say(&self, notice: &Notice, places: &[Place], lifetime: u32) {
        for place in places {
            if let Ok(message) = notice.message(place, lifetime) {
                self.send(place, &message).await;
            }
        }
    }

    async fn ask(&self, search: &Search, places: &[Place]) {
        if let Ok(question) = search.question() {
            for place in places {
                self.send(place, &question).await;
            }
        }
    }

    async fn send(&self, place: &Place, message: &[u8]) {
        let socket = socket2::SockRef::from(&self.socket);
        // It is in there already, or that network is gone.
        socket.join_multicast_v4(&GROUP, &place.address).ok();
        let sent = match socket.set_multicast_if_v4(&place.address) {
            Ok(()) => self.socket.send_to(message, self.to).await,
            Err(error) => Err(error),
        };
        if let Err(error) = sent {
            tracing::debug!(%error, "a network didn't take a packet");
        }
    }
}

/// Where it was said a moment ago.
#[derive(Default)]
struct Answered(HashMap<Ipv4Addr, Instant>);

impl Answered {
    /// On which network `packet` is answered, if it is.
    fn takes<'a>(
        &mut self,
        notice: &'a Notice,
        packet: &[u8],
        from: IpAddr,
        now: Instant,
    ) -> Option<&'a Place> {
        let place = notice.places.iter().find(|place| place.has(from))?;
        self.0.retain(|_, at| now < *at + PAUSE);
        if self.0.contains_key(&place.address) || !notice.is_asked_for(packet) {
            return None;
        }
        self.0.insert(place.address, now);
        Some(place)
    }
}

async fn run(
    line: Line,
    mut changes: watch::Receiver<Notice>,
    mut searches: watch::Receiver<Search>,
    sees: watch::Sender<Vec<Seen>>,
    doubts: Doubts,
) {
    let mut notice = changes.borrow_and_update().clone();
    line.say(&notice, &notice.places, LIFETIME).await;
    // Once more, since nobody says that it arrived.
    let mut again = Some(Instant::now() + PAUSE);
    let mut answered = Answered::default();
    let mut packet = [0; MAX_QUESTION];
    let mut search = Search::default();
    let mut sightings = Sightings::new(doubts);
    // When to ask, and how long to wait after that.
    let mut asks: Option<(Instant, Duration)> = None;
    loop {
        let asks_at = asks.map(|(at, _)| at);
        let deadline = asks_at.into_iter().chain(sightings.deadline()).min();
        tokio::select! {
            changed = changes.changed() => {
                if changed.is_err() {
                    return line.say(&notice, &notice.places, 0).await;
                }
                let old = std::mem::replace(&mut notice, changes.borrow_and_update().clone());
                line.say(&notice, &notice.places, LIFETIME).await;
                again = Some(Instant::now() + PAUSE);
                if notice.places != old.places {
                    // Others are there.
                    asks = asks.map(|_| (Instant::now(), PAUSE));
                }
            }
            Ok(()) = searches.changed() => {
                search = searches.borrow_and_update().clone();
                asks = (!search.is_for_nothing()).then(|| (Instant::now(), PAUSE));
            }
            () = async {
                match deadline {
                    Some(at) => sleep_until(at).await,
                    None => std::future::pending().await,
                }
            } => {
                let now = Instant::now();
                if let Some((_, pause)) = asks.take_if(|(at, _)| *at <= now) {
                    line.ask(&search, &notice.places).await;
                    asks = Some((now + pause, MAX_PAUSE.min(pause * 3)));
                }
            }
            () = async {
                match again {
                    Some(at) => sleep_until(at).await,
                    None => std::future::pending().await,
                }
            } => {
                again = None;
                line.say(&notice, &notice.places, LIFETIME).await;
            }
            read = line.socket.recv_from(&mut packet) => {
                let (count, from) = match read {
                    Ok((count, from)) => (count, from.ip()),
                    // On Windows a packet that is too long is one, too.
                    Err(error) if error.raw_os_error() == Some(WSAEMSGSIZE) => continue,
                    Err(_) => {
                        tokio::time::sleep(Duration::from_millis(50)).await;
                        continue;
                    }
                };
                let (packet, now) = (&packet[..count], Instant::now());
                if let Some(place) = answered.takes(&notice, packet, from, now) {
                    line.say(&notice, std::slice::from_ref(place), LIFETIME).await;
                }
                let place = notice.places.iter().find(|place| place.has(from));
                if let (Some(place), IpAddr::V4(from)) = (place, from) {
                    sightings.take(packet, place, from, &search, now);
                }
            }
        }
        sightings.let_go(&search, Instant::now());
        let all = sightings.all();
        sees.send_if_modified(|seen| {
            let is_new = *seen != all;
            *seen = all;
            is_new
        });
    }
}

#[cfg(test)]
mod tests {
    use simple_dns::Question;

    use super::*;

    const HERE: Ipv4Addr = Ipv4Addr::LOCALHOST;

    fn notice() -> Notice {
        Notice {
            sign: "0123456789abcdef".into(),
            port: 47370,
            about: None,
            places: vec![Place {
                address: HERE,
                mask: Ipv4Addr::new(255, 0, 0, 0),
                others: vec![Ipv6Addr::LOCALHOST],
            }],
        }
    }

    fn question(name: &str, kind: TYPE) -> Vec<u8> {
        let mut packet = Packet::new_query(0);
        let name = Name::new(name).expect("a name");
        let question = Question::new(name, QTYPE::TYPE(kind), CLASS::IN.into(), false);
        packet.questions.push(question);
        packet.build_bytes_vec().expect("a packet")
    }

    fn text(message: &[u8]) -> HashMap<String, Option<String>> {
        let packet = Packet::parse(message).expect("a packet");
        let mut texts = packet.answers.iter().filter_map(|one| match &one.rdata {
            RData::TXT(text) => Some(text.attributes()),
            _ => None,
        });
        texts.next().expect("a text")
    }

    #[test]
    fn what_the_whole_network_hears_names_the_machine_only_while_the_page_is_open() {
        let mut notice = notice();
        let message = notice.message(&notice.places[0], 120).expect("a message");
        assert_eq!(text(&message), HashMap::new());
        let packet = Packet::parse(&message).expect("a packet");
        let names: Vec<_> = packet
            .answers
            .iter()
            .map(|one| one.name.to_string())
            .collect();
        let (instance, host) = (
            "0123456789abcdef._aere-direct._tcp.local",
            "aere-0123456789abcdef.local",
        );
        assert_eq!(names, [SERVICE, instance, instance, host, host]);

        notice.about = Some(Nearby {
            name: "\u{e9}".repeat(150),
            kind: "linux".into(),
            sign: notice.sign.clone(),
            addresses: Some(Vec::new()),
            port: Some(47370),
        });
        let message = notice.message(&notice.places[0], 120).expect("a message");
        let said = text(&message);
        let said = |key: &str| said[key].as_deref();
        assert_eq!(said("name").map(str::len), Some(200));
        assert_eq!(said("kind"), Some("linux"));
        assert_eq!(said("at"), Some("-"));
        assert_eq!(said("port"), Some("47370"));
    }

    #[test]
    fn only_a_question_about_this_machine_is_answered() {
        let notice = notice();
        let instance = notice.instance();
        for (name, kind) in [
            (SERVICE, TYPE::PTR),
            ("_AERE-Direct._tcp.LOCAL", TYPE::PTR),
            (&instance, TYPE::SRV),
            (&instance, TYPE::TXT),
            (&notice.host(), TYPE::A),
        ] {
            assert!(
                notice.is_asked_for(&question(name, kind)),
                "{name} {kind:?}"
            );
        }
        for (name, kind) in [
            (SERVICE, TYPE::TXT),
            ("_airplay._tcp.local", TYPE::PTR),
            ("other._aere-direct._tcp.local", TYPE::SRV),
            ("aere-other.local", TYPE::A),
        ] {
            assert!(
                !notice.is_asked_for(&question(name, kind)),
                "{name} {kind:?}"
            );
        }
        // It says itself what it knows already.
        let mut known = Packet::parse(&notice.message(&notice.places[0], 120).expect("one"))
            .expect("a packet")
            .answers
            .remove(0)
            .into_owned();
        let asked = question(SERVICE, TYPE::PTR);
        let mut asked = Packet::parse(&asked).expect("a packet");
        asked.answers.push(known.clone());
        assert!(!notice.is_asked_for(&asked.build_bytes_vec().expect("a packet")));
        known.ttl = 10;
        asked.answers[0] = known;
        assert!(notice.is_asked_for(&asked.build_bytes_vec().expect("a packet")));
    }

    #[test]
    fn what_isnt_a_question_is_let_go_of() {
        let notice = notice();
        let good = question(SERVICE, TYPE::PTR);
        for end in 0..good.len() {
            assert!(!notice.is_asked_for(&good[..end]), "{end}");
        }
        let mut answer = good.clone();
        answer[2] |= 0x80;
        assert!(!notice.is_asked_for(&answer));
        let mut many = good.clone();
        many[4..6].copy_from_slice(&[0xff, 0xff]);
        assert!(!notice.is_asked_for(&many));
        // A name that leads to itself.
        let mut circle = good[..12].to_vec();
        circle.extend_from_slice(b"\x05aere-\xc0\x0c\x00\x0c\x00\x01");
        assert!(!notice.is_asked_for(&circle));
        assert!(!notice.is_asked_for(&[b'a'; MAX_QUESTION]));
    }

    #[test]
    fn it_answers_its_own_networks_and_each_once_in_a_moment() {
        let mut notice = notice();
        let other = Ipv4Addr::new(192, 0, 2, 1);
        notice.places.push(Place {
            address: other,
            mask: Ipv4Addr::new(255, 255, 255, 0),
            others: Vec::new(),
        });
        let asked = question(SERVICE, TYPE::PTR);
        let begin = Instant::now();
        let mut answered = Answered::default();
        let mut takes = |packet: &[u8], from: &str, after: u64| {
            let (from, now) = (from.parse(), begin + Duration::from_millis(after));
            let place = answered.takes(&notice, packet, from.expect("an address"), now);
            place.map(|place| place.address)
        };
        assert_eq!(takes(b"nothing", "192.0.2.7", 0), None);
        assert_eq!(takes(&asked, "198.51.100.7", 0), None);
        assert_eq!(takes(&asked, "2001:db8::7", 0), None);
        assert_eq!(takes(&asked, "192.0.2.7", 0), Some(other));
        assert_eq!(takes(&asked, "192.0.2.8", 999), None);
        assert_eq!(takes(&asked, "127.0.0.1", 999), Some(HERE));
        assert_eq!(takes(&asked, "192.0.2.8", 1_000), Some(other));
    }

    #[test]
    fn its_name_is_in_it_only_while_the_page_is_open() {
        let about = Nearby {
            name: "Workshop".into(),
            kind: "linux".into(),
            sign: "0123456789abcdef".into(),
            addresses: None,
            port: Some(1),
        };
        let new = |is_looking| Notice::new(about.clone(), 1, Vec::new(), is_looking);
        assert_eq!(new(false).about, None);
        assert_eq!(new(true).about.as_ref(), Some(&about));
        assert_eq!(new(false).sign, about.sign);
    }

    /// Without the network: what would go to all goes to this test.
    #[tokio::test]
    async fn it_is_said_answered_and_taken_back() {
        let hear = UdpSocket::bind((HERE, 0)).await.expect("a socket");
        assert!(open((HERE, 0).into()).is_ok());
        // That one may get a port that another program shares.
        let socket = UdpSocket::bind((HERE, 0)).await.expect("a socket");
        let to = socket.local_addr().expect("an address");
        let notices = Notices::say_on(
            socket,
            hear.local_addr().expect("a port"),
            notice(),
            Doubts::default(),
        );
        let mut packet = [0; 2_000];
        let next = async |packet: &mut [u8; 2_000]| {
            let read = tokio::time::timeout(Duration::from_secs(60), hear.recv(packet)).await;
            let count = read.expect("in time").expect("a packet");
            let packet = Packet::parse(&packet[..count]).expect("a packet");
            let port = packet.answers.iter().find_map(|one| match &one.rdata {
                RData::SRV(to) => Some(to.port),
                _ => None,
            });
            (port.expect("a port"), packet.answers[0].ttl)
        };
        for _ in 0..2 {
            assert_eq!(next(&mut packet).await, (47370, LIFETIME));
        }
        hear.send_to(b"nothing", to).await.expect("sent");
        let asked = question(SERVICE, TYPE::PTR);
        hear.send_to(&asked, to).await.expect("sent");
        assert_eq!(next(&mut packet).await, (47370, LIFETIME));

        notices.change(Notice {
            port: 47371,
            ..notice()
        });
        assert_eq!(next(&mut packet).await, (47371, LIFETIME));
        notices.stop().await;
        let mut last = next(&mut packet).await;
        while last.1 != 0 {
            last = next(&mut packet).await;
        }
        assert_eq!(last, (47371, 0));
    }

    #[tokio::test]
    async fn it_asks_where_another_one_is_until_it_is_told() {
        let hear = UdpSocket::bind((HERE, 0)).await.expect("a socket");
        let socket = UdpSocket::bind((HERE, 0)).await.expect("a socket");
        let to = socket.local_addr().expect("an address");
        let notices = Notices::say_on(
            socket,
            hear.local_addr().expect("a port"),
            notice(),
            Doubts::default(),
        );
        let mut seen = notices.seen();
        let sign = "fedcba9876543210".to_owned();
        notices.look_for(Search {
            is_for_all: false,
            signs: [sign.clone()].into(),
        });
        let mut packet = [0; 2_000];
        let asked = async {
            loop {
                let count = hear.recv(&mut packet).await.expect("a packet");
                let packet = Packet::parse(&packet[..count]).expect("a packet");
                if let Some(question) = packet.questions.first() {
                    return question.qname.to_string();
                }
            }
        };
        let asked = tokio::time::timeout(Duration::from_secs(60), asked).await;
        assert_eq!(asked.expect("in time"), instance(&sign));

        let there = Notice {
            sign: sign.clone(),
            ..notice()
        };
        let said = there.message(&there.places[0], LIFETIME).expect("a packet");
        hear.send_to(&said, to).await.expect("sent");
        let told = seen.wait_for(|seen| !seen.is_empty());
        let told = tokio::time::timeout(Duration::from_secs(60), told).await;
        let told = told.expect("in time").expect("it goes on").clone();
        assert_eq!((&told[0].sign, told[0].route.port), (&sign, 47370));

        // Nobody wants to know it any more.
        notices.look_for(Search::default());
        let gone = seen.wait_for(Vec::is_empty);
        let gone = tokio::time::timeout(Duration::from_secs(60), gone).await;
        assert!(gone.expect("in time").is_ok());
    }
}
