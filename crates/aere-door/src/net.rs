//! The lines of machines that come without SSH: the port they come to, and one task for each.

use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use aere_secure::{
    DirectLine, Heard, Identity, Said, Side, Way, clean_route, is_presence, sign_of,
};
use aere_wire::{DirectWord, Nearby, Route};
use socket2::{Domain, Protocol, SockRef, Socket, TcpKeepalive, Type};
use tokio::io::{AsyncReadExt as _, AsyncWrite, AsyncWriteExt as _};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{Notify, watch};
use tokio::task::JoinSet;
use tokio::time::Instant;

use crate::door::{Seat, Seats, ToLine};
use crate::seen::Tried;
use crate::ssh::Address;
use crate::tailscale::{Tailscale, is_tailscale_text};

/// Without a word of who it is, or without any use.
const IDLE_TIME: Duration = Duration::from_secs(20);
/// Somebody who takes nothing of what they are sent for this long is gone.
const SEND_TIME: Duration = Duration::from_secs(20);
const SEND_SIZE: usize = 64 * 1024;
/// To find another machine, at all its addresses.
const DIAL_TIME: Duration = Duration::from_secs(20);
/// For one address.
const CONNECT_TIME: Duration = Duration::from_secs(8);
/// It has to say who it is by then too.
const MEET_TIME: Duration = Duration::from_secs(12);
/// Where it is likely to be is tried that much sooner than elsewhere.
const HEAD_START: Duration = Duration::from_millis(700);
/// A name may lead to many addresses.
const MAX_OF_NAME: usize = 4;
/// Or who doesn't even say that it arrived.
#[cfg(target_os = "linux")]
const DEAD_TIME: Duration = Duration::from_secs(30);
/// For what they are still told, once nobody may be here any more.
pub(crate) const LEAVE_TIME: Duration = Duration::from_secs(2);
/// Who came in and hasn't said who they are.
const MAX_STRANGERS: usize = 64;
/// From one machine.
const MAX_OF_ONE: usize = 8;
const READ_SIZE: usize = 16 * 1024;

type IsThisMachine = Arc<dyn Fn(IpAddr) -> bool + Send + Sync>;

/// What the lines have to know.
pub(crate) struct Lines {
    pub identity: Arc<Identity>,
    pub seats: Seats,
    /// While the page is open: anybody may know what machine this is.
    pub is_looking: watch::Receiver<bool>,
    /// What it says of itself then, or to the person's own machines.
    pub about: watch::Receiver<Option<Nearby>>,
    pub tailscale: Tailscale,
    pub is_this_machine: IsThisMachine,
    pub strangers: Strangers,
    pub tried: Tried,
}

/// The first of `ports` that is free, for all networks this machine is on.
pub(crate) fn listen(ports: &[u16]) -> io::Result<TcpListener> {
    let mut problem = io::Error::from(io::ErrorKind::AddrInUse);
    for port in ports {
        let both = SocketAddr::from((Ipv6Addr::UNSPECIFIED, *port));
        if is_taken(*port) {
            continue;
        }
        // Where there is no IPv6.
        let old = SocketAddr::from((Ipv4Addr::UNSPECIFIED, *port));
        match bind(both).or_else(|_| bind(old)) {
            Ok(listener) => return Ok(listener),
            Err(error) => problem = error,
        }
    }
    Err(problem)
}

/// A Mac and Windows give out a port for IPv6 that another program has for IPv4, and that one would get the calls.
fn is_taken(port: u16) -> bool {
    if port == 0 {
        return false;
    }
    if cfg!(windows) {
        // It is given back at once. A call to a free port takes Windows seconds to turn down.
        return std::net::TcpListener::bind((Ipv4Addr::UNSPECIFIED, port)).is_err();
    }
    let there = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
    let wait = Duration::from_millis(200);
    cfg!(target_os = "macos") && std::net::TcpStream::connect_timeout(&there, wait).is_ok()
}

fn bind(address: SocketAddr) -> io::Result<TcpListener> {
    let socket = Socket::new(
        Domain::for_address(address),
        Type::STREAM,
        Some(Protocol::TCP),
    )?;
    if address.is_ipv6() {
        socket.set_only_v6(false)?;
    }
    // On Windows this would let another program have the same port.
    #[cfg(unix)]
    socket.set_reuse_address(true)?;
    socket.set_nonblocking(true)?;
    socket.bind(&address.into())?;
    socket.listen(64)?;
    TcpListener::from_std(socket.into())
}

/// Until `is_over`, or nobody can say that any more. Then those who are left get what they are still told, and go.
pub(crate) async fn accept(
    listener: TcpListener,
    lines: Arc<Lines>,
    mut is_over: watch::Receiver<bool>,
) {
    let mut all = JoinSet::new();
    loop {
        tokio::select! {
            () = over(&mut is_over) => break,
            accepted = listener.accept() => match accepted {
                Ok((socket, from)) => {
                    let from = from.ip().to_canonical();
                    // A program here, a chat's agent say, has no business on this line.
                    if (lines.is_this_machine)(from) {
                        continue;
                    }
                    if let Some(stranger) = lines.strangers.come(from) {
                        all.spawn(serve(socket, from, stranger, lines.clone(), is_over.clone()));
                    }
                }
                Err(error) => {
                    // Too many open files, say. It would come back at once.
                    tracing::warn!(%error, "a line couldn't be taken");
                    tokio::time::sleep(Duration::from_millis(200)).await;
                }
            },
            Some(_) = all.join_next() => {}
        }
    }
    drop(listener);
    let rest = async { while all.join_next().await.is_some() {} };
    tokio::time::timeout(LEAVE_TIME, rest).await.ok();
}

async fn over(is_over: &mut watch::Receiver<bool>) {
    is_over.wait_for(|is| *is).await.ok();
}

/// Those who haven't said who they are. When there are too many, one makes room for the next: of the machine that has the most of them, so
/// that nobody keeps the others out with many lines.
#[derive(Default)]
pub(crate) struct Strangers(Arc<Mutex<Vec<Place>>>);

struct Place {
    number: u64,
    from: IpAddr,
    has_asked: bool,
    /// The person is looking at its number.
    is_asked_about: bool,
    leave: Arc<Notify>,
}

/// One machine may have any address of an IPv6 network.
fn machine(address: IpAddr) -> IpAddr {
    match address {
        IpAddr::V4(_) => address,
        IpAddr::V6(it) => Ipv6Addr::from_bits(it.to_bits() >> 64 << 64).into(),
    }
}

impl Strangers {
    fn come(&self, from: IpAddr) -> Option<Stranger> {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let number = NEXT.fetch_add(1, Ordering::Relaxed);
        let from = machine(from);
        let mut all = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let of = |from: IpAddr| all.iter().filter(|one| one.from == from).count();
        if of(from) >= MAX_OF_ONE {
            return None;
        }
        if all.len() >= MAX_STRANGERS {
            // Of those the silent ones first, then the oldest.
            let may_go = all.iter().enumerate();
            let may_go = may_go.filter(|(_, one)| !one.is_asked_about);
            let worth = |(at, one): &(usize, &Place)| (of(one.from), !one.has_asked, Reverse(*at));
            let (at, _) = may_go.max_by_key(worth)?;
            all.remove(at).leave.notify_one();
        }
        let leave = Arc::new(Notify::new());
        let place = Place {
            number,
            from,
            has_asked: false,
            is_asked_about: false,
            leave: leave.clone(),
        };
        all.push(place);
        let all = self.0.clone();
        Some(Stranger { number, all, leave })
    }
}

/// A place among the [`Strangers`], free again when this is dropped.
struct Stranger {
    number: u64,
    all: Arc<Mutex<Vec<Place>>>,
    leave: Arc<Notify>,
}

impl Stranger {
    fn note(&self, change: impl FnOnce(&mut Place)) {
        let mut all = self.all.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(place) = all.iter_mut().find(|one| one.number == self.number) {
            change(place);
        }
    }
}

impl Drop for Stranger {
    fn drop(&mut self) {
        let mut all = self.all.lock().unwrap_or_else(PoisonError::into_inner);
        all.retain(|one| one.number != self.number);
    }
}

/// What woke a line up.
enum Woke {
    Read(io::Result<usize>),
    Told(Option<ToLine>),
    ToldOurs(Option<ToLine>),
    Late,
    /// It made room for another one, or nobody may be here any more.
    MustGo,
}

/// One that came in.
async fn serve(
    socket: TcpStream,
    from: IpAddr,
    stranger: Stranger,
    lines: Arc<Lines>,
    is_over: watch::Receiver<bool>,
) {
    if prepare(&socket).is_err() {
        return;
    }
    let mut own_machine = None;
    if let Ok(here) = socket.local_addr() {
        let here = here.ip().to_canonical();
        own_machine = lines.tailscale.own_machine(from, here).await;
    }
    let line = DirectLine::new(Side::Listens);
    let stranger = Some(stranger);
    talk(socket, line, own_machine, stranger, None, lines, is_over).await;
}

/// Where a machine is that this one opens.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct There {
    /// All of them are tried at once.
    pub routes: Vec<Route>,
    /// [`sign_of`] it. One that says it is another one isn't greeted.
    pub sign: String,
    /// Its key, once it is known.
    pub host: Option<String>,
    /// The person pressed Connect just now.
    pub is_to_connect: bool,
    /// Something else answered there.
    pub passed_over: Vec<SocketAddr>,
    /// Over SSH instead, and nothing of the above counts.
    pub ssh: Option<Address>,
}

/// This machine opens that one: `seat` hears what it says. Dropped, there is no line to it.
pub(crate) async fn reach(
    goal: There,
    mut seat: Seat,
    lines: Arc<Lines>,
    is_over: watch::Receiver<bool>,
) {
    let is_refused = Refused::default();
    let look = dial(&goal, &lines.tried, &lines.is_this_machine, &is_refused);
    let found = tokio::select! {
        found = tokio::time::timeout(DIAL_TIME, look) => found,
        // Nothing is said to it before there is a line, but that it is over.
        _ = seat.next() => return,
    };
    let Ok(Some((socket, mut line, at))) = found else {
        if goal.host.is_some() && is_refused.load(Ordering::Relaxed) {
            seat.refused().await;
        }
        return;
    };
    if goal.is_to_connect {
        line.say(&DirectWord::Connects {});
    }
    let binding = line.binding().map(str::to_owned);
    if let Some(binding) = binding.filter(|_| line.begin_use()) {
        // Not the socket's word for it: when the other side has closed it already there is none.
        seat.opened(binding, at).await;
        talk(socket, line, None, None, Some(seat), lines, is_over).await;
    }
}

/// A machine answered that nothing takes lines there.
type Refused = Arc<AtomicBool>;

/// The first where it answers.
///
/// While its key isn't known, anybody near may say first that they are it. So where it proved itself before goes first, and where it was
/// looked for in vain comes last.
async fn dial(
    goal: &There,
    tried: &Tried,
    is_this_machine: &IsThisMachine,
    is_refused: &Refused,
) -> Option<(TcpStream, DirectLine, SocketAddr)> {
    for there in &goal.passed_over {
        tried.doubt(&goal.sign, *there);
    }
    let mut tries = JoinSet::new();
    for ((address, port), waits) in all_places(goal, tried) {
        let (goal, tried) = (goal.clone(), tried.clone());
        let (is_this_machine, is_refused) = (is_this_machine.clone(), is_refused.clone());
        tries.spawn(async move {
            if waits {
                tokio::time::sleep(HEAD_START).await;
            }
            let found = tokio::net::lookup_host((address, port)).await.ok()?;
            for there in found.take(MAX_OF_NAME) {
                // Another machine said where it is: that is never here.
                if goal.passed_over.contains(&there) || is_this_machine(there.ip().to_canonical()) {
                    continue;
                }
                let met = tokio::time::timeout(MEET_TIME, meet(there, &goal, &is_refused)).await;
                if let Ok(Some((socket, line))) = met {
                    // Without its key anybody may have said that. The greeting shows it.
                    if goal.host.is_some() {
                        tried.is_it(&goal.sign, there);
                    }
                    return Some((socket, line, there));
                }
                // Not where another one was faster: nothing is known of that place then.
                tried.doubt(&goal.sign, there);
            }
            None
        });
    }
    while let Some(tried) = tries.join_next().await {
        if let Ok(Some(found)) = tried {
            return Some(found);
        }
    }
    None
}

/// Also where it proved itself before. Whether each waits until the likely ones were asked.
fn all_places(goal: &There, tried: &Tried) -> BTreeMap<(String, u16), bool> {
    let found = tried.found(&goal.sign);
    let found: BTreeSet<_> = found
        .iter()
        .map(|it| (it.ip().to_string(), it.port()))
        .collect();
    let mut all = places(&goal.routes);
    all.extend(found.iter().cloned());
    let waits = |place: &(String, u16)| {
        let route = Route {
            addresses: vec![place.0.clone()],
            port: place.1,
        };
        goal.host.is_none()
            && match found.is_empty() {
                true => tried.is_doubted(&goal.sign, &route, Instant::now()),
                false => !found.contains(place),
            }
    };
    all.into_iter().map(|it| (it.clone(), waits(&it))).collect()
}

/// Only numbers, and names of Tailscale's: any other would be looked up who knows where.
///
/// On its own network a machine says which port it has today. Over Tailscale nobody does, and it may have another one since it was opened
/// anew: there each is tried.
fn places(routes: &[Route]) -> BTreeSet<(String, u16)> {
    let mut all = BTreeSet::new();
    for route in routes.iter().filter_map(clean_route) {
        for address in route.addresses {
            if is_tailscale_text(&address) {
                all.extend(aere_wire::PORTS.map(|port| (address.clone(), port)));
            } else if address.parse::<IpAddr>().is_err() {
                continue;
            }
            all.insert((address, route.port));
        }
    }
    all
}

/// Something answers: is it Aere, and the right one?
async fn meet(
    there: SocketAddr,
    goal: &There,
    is_refused: &Refused,
) -> Option<(TcpStream, DirectLine)> {
    let sign = goal.sign.clone();
    let mut line = Asker::dial(there, Some(is_refused)).await?;
    let DirectWord::ItsMe { proof } = line.ask(&DirectWord::AreYou { sign }).await? else {
        return None;
    };
    let (proof, binding) = (proof?, line.line.binding()?);
    let host = goal.host.as_ref();
    let is_it = host.is_none_or(|host| is_presence(&proof, host, binding));
    is_it.then_some((line.socket, line.line))
}

/// What a machine there says of itself, if its page for connecting is open or it knows this one as the same person's.
pub(crate) async fn who_is_at(there: SocketAddr) -> Option<Nearby> {
    let mut line = Asker::dial(there, None).await?;
    match line.ask(&DirectWord::WhoAreYou {}).await? {
        DirectWord::Me { nearby } => nearby,
        _ => None,
    }
}

/// A line that this machine made, on which nothing was greeted yet.
struct Asker {
    socket: TcpStream,
    line: DirectLine,
}

impl Asker {
    async fn dial(there: SocketAddr, is_refused: Option<&Refused>) -> Option<Self> {
        let connected = tokio::time::timeout(CONNECT_TIME, TcpStream::connect(there)).await;
        let connected = connected.ok()?;
        if let (Err(error), Some(is_refused)) = (&connected, is_refused)
            && error.kind() == io::ErrorKind::ConnectionRefused
        {
            is_refused.store(true, Ordering::Relaxed);
        }
        let socket = connected.ok()?;
        prepare(&socket).ok()?;
        let line = DirectLine::new(Side::Dials);
        let mut new = Self { socket, line };
        while new.hear().await? != Heard::Opened {}
        Some(new)
    }

    async fn ask(&mut self, word: &DirectWord) -> Option<DirectWord> {
        self.line.say(word);
        loop {
            if let Heard::Word(word) = self.hear().await? {
                return Some(word);
            }
        }
    }

    /// `None`: it is over.
    async fn hear(&mut self) -> Option<Heard> {
        let mut buffer = [0; 4096];
        loop {
            if let Some(heard) = self.line.next_heard() {
                return (!matches!(heard, Heard::Over(_))).then_some(heard);
            }
            send(&mut self.socket, &self.line.outgoing()).await.ok()?;
            match self.socket.read(&mut buffer).await {
                Ok(0) | Err(_) => return None,
                Ok(count) => self.line.take(&buffer[..count]),
            }
        }
    }
}

/// `false`: this line isn't for that any more.
fn told_ours(line: &mut DirectLine, told: Option<ToLine>) -> bool {
    match told {
        Some(ToLine::Line(said)) => {
            line.ask(&said);
            true
        }
        Some(ToLine::Welcome { peer }) => line.is_now(&peer),
        Some(ToLine::Asked) => true,
        Some(ToLine::End) | None => false,
    }
}

/// One line, both ways: `ours` is what this machine asks of the other one.
async fn talk(
    mut socket: TcpStream,
    mut line: DirectLine,
    own_machine: Option<String>,
    mut stranger: Option<Stranger>,
    mut ours: Option<Seat>,
    lines: Arc<Lines>,
    mut is_over: watch::Receiver<bool>,
) {
    let mut is_to_connect = false;
    let mut seat: Option<Seat> = None;
    let mut idle_since = Instant::now();
    let mut buffer = vec![0; READ_SIZE];
    loop {
        // While it doesn't take what it is sent, nothing more is read from it either.
        let out = line.outgoing();
        if send(&mut socket, &out).await.is_err() {
            return;
        }
        for seat in seat.iter_mut().chain(&mut ours) {
            seat.sent();
        }
        let is_idle = seat.is_none() && ours.is_none();
        let woke = tokio::select! {
            read = socket.read(&mut buffer) => Woke::Read(read),
            told = async {
                match &mut seat {
                    Some(seat) => seat.next().await,
                    None => std::future::pending().await,
                }
            } => Woke::Told(told),
            told = async {
                match &mut ours {
                    Some(ours) => ours.next().await,
                    None => std::future::pending().await,
                }
            } => Woke::ToldOurs(told),
            () = tokio::time::sleep_until(idle_since + IDLE_TIME), if is_idle => Woke::Late,
            () = async {
                match &stranger {
                    Some(stranger) => stranger.leave.notified().await,
                    None => std::future::pending().await,
                }
            } => Woke::MustGo,
            () = over(&mut is_over), if is_idle => Woke::MustGo,
        };
        match woke {
            Woke::Read(Ok(0) | Err(_)) => line.socket_ended(),
            Woke::Read(Ok(count)) => line.take(&buffer[..count]),
            Woke::Late | Woke::MustGo => return,
            Woke::Told(Some(ToLine::Line(said))) => {
                line.answer(&said);
            }
            Woke::Told(Some(ToLine::Asked)) => {
                if let Some(stranger) = &stranger {
                    stranger.note(|place| place.is_asked_about = true);
                }
            }
            Woke::Told(Some(ToLine::Welcome { peer })) => {
                let is_now = line.is_now(&peer);
                if is_now {
                    stranger = None;
                }
                if let Some(seat) = &seat {
                    seat.is_now(is_now).await;
                }
            }
            // It ended there, or there was too much to say. Whoever it was, a new line shows again who comes.
            Woke::Told(Some(ToLine::End) | None) => {
                seat = None;
                line.end_answering();
                if ours.is_none() {
                    line.close();
                    return leave(socket, &line.outgoing()).await;
                }
            }
            Woke::ToldOurs(told) => {
                if !told_ours(&mut line, told) {
                    ours = None;
                    line.end_use();
                    if seat.is_none() {
                        line.close();
                        return leave(socket, &line.outgoing()).await;
                    }
                }
            }
        }
        while let Some(heard) = line.next_heard() {
            match heard {
                Heard::Opened => {}
                Heard::Word(word) => {
                    if let Some(stranger) = &stranger {
                        stranger.note(|place| place.has_asked = true);
                    }
                    match word {
                        DirectWord::Connects {} => is_to_connect = true,
                        DirectWord::WhoAreYou {} => {
                            let may_know = own_machine.is_some() || *lines.is_looking.borrow();
                            let about = lines.about.borrow().clone();
                            let nearby = about.filter(|_| may_know);
                            line.say(&DirectWord::Me { nearby });
                        }
                        DirectWord::AreYou { sign } => {
                            let is_it = sign == sign_of(lines.identity.id());
                            let binding = line.binding().filter(|_| is_it);
                            let proof = binding.map(|binding| lines.identity.presence(binding));
                            line.say(&DirectWord::ItsMe { proof });
                        }
                        DirectWord::Me { .. } | DirectWord::ItsMe { .. } => {}
                    }
                }
                Heard::Theirs(Said::Line(said)) => {
                    if let Some(stranger) = &stranger {
                        stranger.note(|place| place.has_asked = true);
                    }
                    if seat.is_none() {
                        let Some(binding) = line.binding().map(str::to_owned) else {
                            return;
                        };
                        let way = Way::Direct {
                            binding,
                            is_to_connect,
                            own_machine: own_machine.clone(),
                        };
                        seat = lines.seats.take(way).await;
                    }
                    let Some(seat) = &seat else {
                        return;
                    };
                    let peer = line.peer().map(str::to_owned);
                    seat.hear(said, peer).await;
                }
                Heard::Theirs(Said::End) => {
                    seat = None;
                    if stranger.is_none() {
                        idle_since = Instant::now();
                    }
                }
                Heard::Ours(Said::Line(said)) => {
                    let Some(seat) = &mut ours else {
                        continue;
                    };
                    let is_known = line.peer().is_some();
                    seat.hear(said, None).await;
                    // Its next line may be a long one, which only one that is known may send.
                    if !is_known {
                        seat.is_settled().await;
                        while let Some(told) = seat.next_now() {
                            if !told_ours(&mut line, Some(told)) {
                                ours = None;
                                line.end_use();
                                break;
                            }
                        }
                    }
                }
                Heard::Ours(Said::End) => {
                    ours = None;
                    idle_since = Instant::now();
                }
                Heard::Over(_) => return,
            }
        }
    }
}

async fn send(socket: &mut TcpStream, out: &[u8]) -> io::Result<()> {
    send_within(SEND_TIME, socket, out).await
}

/// `time`: for each part that it takes. A slow network takes a long line all the same.
async fn send_within(
    time: Duration,
    socket: &mut (impl AsyncWrite + Unpin),
    mut out: &[u8],
) -> io::Result<()> {
    while !out.is_empty() {
        // Windows takes all of it at once, and then nothing for as long as it is on its way.
        let part = &out[..out.len().min(SEND_SIZE)];
        match tokio::time::timeout(time, socket.write(part)).await?? {
            0 => return Err(io::ErrorKind::WriteZero.into()),
            sent => out = &out[sent..],
        }
    }
    Ok(())
}

/// Closed while something of theirs is unread, it would take back what they were told last.
async fn leave(mut socket: TcpStream, last: &[u8]) {
    if send(&mut socket, last).await.is_ok() && socket.shutdown().await.is_ok() {
        let mut rest = [0; 1024];
        let read = async { while matches!(socket.read(&mut rest).await, Ok(1..)) {} };
        tokio::time::timeout(LEAVE_TIME, read).await.ok();
    }
}

/// A line that went dead without a word is noticed within half a minute.
fn prepare(socket: &TcpStream) -> io::Result<()> {
    socket.set_nodelay(true)?;
    let alive = TcpKeepalive::new()
        .with_time(Duration::from_secs(15))
        .with_interval(Duration::from_secs(5));
    #[cfg(not(windows))]
    let alive = alive.with_retries(3);
    let socket = SockRef::from(socket);
    // Nor for what was sent and never arrived: that can take a quarter of an hour elsewhere.
    #[cfg(target_os = "linux")]
    socket.set_tcp_user_timeout(Some(DEAD_TIME))?;
    socket.set_tcp_keepalive(&alive)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn is_gone(one: &Stranger) -> bool {
        let all = one.all.lock().expect("no test broke while it held this");
        !all.iter().any(|place| place.number == one.number)
    }

    #[test]
    fn one_machine_takes_only_so_many_places() {
        let strangers = Strangers::default();
        let from = |text: &str| strangers.come(text.parse().expect("an address"));
        let lan: Vec<_> = (0..=MAX_OF_ONE).map(|_| from("192.0.2.7")).collect();
        assert_eq!(lan.iter().flatten().count(), MAX_OF_ONE);
        // With as many addresses as it likes.
        let many = (0..=MAX_OF_ONE).map(|n| from(&format!("2001:db8::{n}")));
        assert_eq!(
            many.collect::<Vec<_>>().iter().flatten().count(),
            MAX_OF_ONE
        );
        drop(lan);
        assert!(from("192.0.2.7").is_some());
    }

    #[test]
    fn a_machine_is_looked_for_where_it_may_be() {
        let route = |addresses: &[&str], port| Route {
            addresses: addresses.iter().map(|one| (*one).to_owned()).collect(),
            port,
        };
        let near = route(&["192.0.2.7", "mini.example", "localhost", "0"], 50_000);
        let all = places(&[near, route(&["192.0.2.7"], 22)]);
        assert_eq!(all, BTreeSet::from([("192.0.2.7".to_owned(), 50_000)]));
        // It may have another port today, which nothing says over Tailscale.
        for far in ["100.64.0.7", "mini.tail.ts.net"] {
            let all = places(&[route(&[far], 50_000)]);
            let ports: Vec<_> = all.iter().map(|(_, port)| *port).collect();
            assert_eq!(ports, [47_370, 47_371, 47_372, 47_373, 50_000]);
        }
    }

    /// The one where it was before is asked first, also where nobody names it any more, and one that was tried in vain last.
    #[test]
    fn the_likely_places_are_tried_first() {
        let sign = sign_of(Identity::new().id());
        let there = |n: u8| SocketAddr::from(([192, 0, 2, n], 47_370));
        let goal = |host: Option<&str>| There {
            routes: vec![Route {
                addresses: [1, 2].map(|n| there(n).ip().to_string()).into(),
                port: 47_370,
            }],
            sign: sign.clone(),
            host: host.map(str::to_owned),
            is_to_connect: true,
            passed_over: Vec::new(),
            ssh: None,
        };
        let tried = Tried::default();
        let waits = |host| {
            let all = all_places(&goal(host), &tried).into_iter();
            all.map(|((address, _), waits)| (address, waits))
                .collect::<Vec<_>>()
        };
        let is = |n: u8, waits| (there(n).ip().to_string(), waits);
        assert_eq!(waits(None), [is(1, false), is(2, false)]);
        tried.doubt(&sign, there(1));
        assert_eq!(waits(None), [is(1, true), is(2, false)]);
        tried.is_it(&sign, there(3));
        assert_eq!(waits(None), [is(1, true), is(2, true), is(3, false)]);
        // Each has to prove at once that it is this one.
        let all = [is(1, false), is(2, false), is(3, false)];
        assert_eq!(waits(Some("its key")), all);
    }

    /// Whoever answers there has to prove that it is the one that is known, before this machine says who it is. Where its key isn't known
    /// yet, what it answers proves nothing.
    #[tokio::test]
    async fn only_the_right_machine_is_met() {
        let (wanted, other) = (Identity::new(), Identity::new());
        for (answers, is_known, is_met) in [
            (Some(&wanted), true, true),
            (Some(&other), true, false),
            (None, true, false),
            (Some(&other), false, true),
        ] {
            let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await;
            let listener = listener.expect("a port");
            let there = listener.local_addr().expect("an address");
            let route = Route {
                addresses: vec![there.ip().to_string()],
                port: there.port(),
            };
            // Another one takes its time. Nothing is known of it when this one was faster.
            let takes_long = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await;
            let takes_long = takes_long.expect("a port");
            let silent = Route {
                port: takes_long.local_addr().expect("an address").port(),
                ..route.clone()
            };
            let mut routes = vec![route.clone()];
            routes.extend(is_met.then(|| silent.clone()));
            let goal = There {
                routes,
                sign: sign_of(wanted.id()),
                host: is_known.then(|| wanted.id().to_owned()),
                is_to_connect: false,
                passed_over: Vec::new(),
                ssh: None,
            };
            let answer = async {
                let (socket, _) = listener.accept().await.expect("it comes");
                let line = DirectLine::new(Side::Listens);
                let mut line = Asker { socket, line };
                assert_eq!(line.hear().await, Some(Heard::Opened));
                let sign = goal.sign.clone();
                let asked = Heard::Word(DirectWord::AreYou { sign });
                assert_eq!(line.hear().await, Some(asked));
                let binding = line.line.binding().expect("it is open").to_owned();
                let proof = answers.map(|it| it.presence(&binding));
                line.line.say(&DirectWord::ItsMe { proof });
                line.hear().await
            };
            let tried = Tried::default();
            let is_this_machine: IsThisMachine = Arc::new(|_| false);
            let dial = async {
                let found = dial(&goal, &tried, &is_this_machine, &Refused::default()).await;
                found.map(|(.., at)| at)
            };
            let both = async { tokio::join!(dial, answer) };
            let both = tokio::time::timeout(Duration::from_secs(60), both).await;
            assert_eq!(both.expect("in time"), (is_met.then_some(there), None));
            assert_eq!(
                tried.is_doubted(&goal.sign, &route, Instant::now()),
                !is_met
            );
            assert!(!tried.is_doubted(&goal.sign, &silent, Instant::now()));
            let found = (is_known && is_met).then_some(there);
            assert_eq!(tried.found(&goal.sign), Vec::from_iter(found));
        }
    }

    /// However slowly, as long as it takes something.
    #[tokio::test]
    async fn a_line_waits_for_whoever_still_reads() {
        let time = Duration::from_millis(200);
        let (mut here, mut there) = tokio::io::duplex(1);
        let read = async {
            for _ in 0..60 {
                tokio::time::sleep(time / 40).await;
                there.read_u8().await.expect("some of it");
            }
        };
        // Whoever reads goes first, each time: on a machine that stood still both times are over at once.
        let send = send_within(time, &mut here, &[b'x'; 60]);
        let ((), sent) = futures::future::join(read, send).await;
        assert!(sent.is_ok());
        let stuck = send_within(time / 40, &mut here, b"xx").await;
        assert_eq!(stuck.expect_err("full").kind(), io::ErrorKind::TimedOut);
    }

    #[test]
    fn whoever_has_the_most_makes_room() {
        let strangers = Strangers::default();
        let from = |text: &str| strangers.come(text.parse().expect("an address"));
        let phone = from("192.0.2.1").expect("a place");
        let asked_about = from("192.0.2.2").expect("a place");
        asked_about.note(|place| place.is_asked_about = true);
        let mut others = Vec::new();
        let mut machine = 0;
        while others.len() < MAX_STRANGERS - 2 {
            others.push(from(&format!("198.51.100.{}", machine / 4)).expect("a place"));
            machine += 1;
        }
        others[0].note(|place| place.has_asked = true);
        let new = from("192.0.2.3").expect("room is made");
        assert!(is_gone(&others[1]), "the oldest that said nothing");
        assert_eq!(others.iter().filter(|one| is_gone(one)).count(), 1);
        for one in [&phone, &asked_about, &new] {
            assert!(!is_gone(one));
        }
    }
}
