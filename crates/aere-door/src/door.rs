//! Does what the [`Host`] says: it has the lines, the clock, the file and the tasks.

use std::collections::{HashMap, HashSet};
use std::io::{self, Write as _};
use std::net::{IpAddr, SocketAddr};
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::task::{Context, Poll};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use aere_secure::{
    Allowed, Gate, GrantStamp, Identity, Invite, KeyProblem, KeyStore, Now, Pairing, Way, sign_of,
};
use aere_wire::{
    BytesProblem, Desk, DeviceKind, GrantAsk, Grants, Id, Nearby, Refusal, Route, ScreenGrant,
    WorkOpening,
};
use futures::stream::BoxStream;
use futures::{FutureExt as _, StreamExt as _};
use loft_protocol::{
    DoorAsking, DoorBefore, DoorDevice, DoorScreenGrant, DoorScreenShare, DoorStatus, DoorWish,
    DoorWishKind, Machine as OtherMachine, MachineAct, TerminalLook, TerminalThereAct,
    TerminalTold,
};
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncRead, AsyncWrite, DuplexStream, ReadBuf};
use tokio::sync::{Notify, mpsc, oneshot, watch};
use tokio::task::{JoinHandle, JoinSet};

use crate::engine::{Change, Engine};
use crate::finder::{self, OnTailscale};
use crate::host::{Done, FromSocket, Host, Machine, Out, ToSocket, Wish};
use crate::nearby;
use crate::net::{self, Lines, Strangers};
use crate::notices::{Notice, Notices};
use crate::pipe::Line;
use crate::reach::{
    Came, Do, Found, Guests, Others, Place, Sites, Told, Trouble, WorkMoved, WorkThere,
};
use crate::seen::{Search, Seen, Tried};
use crate::ssh::{self, Address, Ssh};
use crate::tailscale::{FindProgram, Tailscale};

/// The ports, the first that is free: devices look at these.
pub const PORTS: [u16; 4] = [47_370, 47_371, 47_372, 47_373];
/// All of them are taken: again in a while.
const PORT_PAUSE: Duration = Duration::from_secs(30);
/// Nothing tells that this machine is on another network now. While it listens, it looks.
const NETWORKS_PAUSE: Duration = Duration::from_secs(60);
/// Whoever knocks doesn't make it look each time.
const NETWORKS_AGE: Duration = Duration::from_secs(10);
/// When it looks so many seconds later, it slept in between.
const SLEPT: i64 = 90;
/// When devices were here last needn't be on the disk at once.
const TIMES_PAUSE: Duration = Duration::from_secs(300);
/// Nor where other machines are, which they may say all the time.
const PLACES_PAUSE: Duration = Duration::from_secs(10);
/// The disk was full, say.
const SAVE_PAUSE: Duration = Duration::from_secs(30);
/// What waits for one line to be sent. More: it is gone, and the device comes back.
const MAX_WAITING: usize = 4 * aere_wire::MAX_LINE_BYTES;
/// Lines that wait to be answered, of all devices together. After that they aren't read.
const MAX_UNREAD: usize = 64;
/// Between two looks at a chat of another machine's: an answer that comes in there is a new one many times a second.
const CHAT_PAUSE: Duration = Duration::from_millis(100);
/// A machine that says nothing of its folders for this long won't.
const FOLDERS_TIME: Duration = Duration::from_secs(20);
const GONE: &str = "Aere is closing.";

pub struct Settings {
    pub machine: Machine,
    /// What people call this machine.
    pub name: String,
    /// For the keys and the list of devices. Only the person's account reads it.
    pub folder: PathBuf,
    /// [`PORTS`].
    pub ports: Vec<u16>,
    /// Whether it says on the network where it is.
    pub is_announced: bool,
    pub tailscale: FindProgram,
    pub ssh: Ssh,
    /// [`crate::is_this_machine`].
    pub is_this_machine: Arc<dyn Fn(IpAddr) -> bool + Send + Sync>,
}

/// Where devices come in. Nobody does until the person opens its page.
pub struct Door {
    to: mpsc::Sender<Msg>,
    here: (String, String),
    seats: Seats,
    sites: Arc<Sites>,
    guests: Arc<Guests>,
    status: watch::Receiver<DoorStatus>,
    machines: Arc<watch::Sender<Option<Vec<OtherMachine>>>>,
    works: Arc<watch::Sender<Vec<WorkThere>>>,
    watchers: Arc<watch::Sender<Watchers>>,
    task: tokio::sync::Mutex<Option<JoinHandle<()>>>,
}

/// How many look, and at what.
#[derive(Clone, Copy, Default)]
struct Watchers {
    /// At the page for connecting.
    pages: usize,
    /// At the machines, the page too.
    all: usize,
}

/// It is done, but would be forgotten when Aere ends: the list of devices couldn't be written. It is tried again.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Unsaved;

impl std::fmt::Display for Unsaved {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("The list of devices couldn\u{2019}t be saved. Is the disk full?")
    }
}

impl std::error::Error for Unsaved {}

/// Answers the person once what they decided is on the disk.
type After = Box<dyn FnOnce(Result<(), Unsaved>) + Send>;

/// Result of a local permission or pairing card action.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CardResult {
    /// Applied (and saved, if applicable).
    Ok,
    /// No such device or question any more.
    Gone,
    /// A remote device sent input within the last two seconds; try again in a moment.
    Wait,
}

pub(crate) fn confirm_guard(allow: bool, is_person_here: bool) -> CardResult {
    if allow && !is_person_here {
        CardResult::Wait
    } else {
        CardResult::Ok
    }
}

pub(crate) fn answer_wish_for_host(
    host: &mut Host,
    device: String,
    terminal: Option<bool>,
    now: Now,
) -> CardResult {
    let current = host.gate.grants(&device);
    let about = Wish {
        device,
        ask: GrantAsk::Terminal,
    };
    let picked = terminal.map(|terminal| Grants {
        terminal,
        ..current
    });
    if picked.is_some_and(|next| grants_expand(current, next)) && !host.is_person_here(now) {
        CardResult::Wait
    } else if host.answer_wish(&about, picked, now) {
        CardResult::Ok
    } else {
        CardResult::Gone
    }
}

pub(crate) fn answer_screen_wish_for_host(
    host: &mut Host,
    device: String,
    screen: Option<ScreenGrant>,
    now: Now,
) -> CardResult {
    let current = host.gate.grants(&device);
    match host.wish().cloned() {
        Some(about)
            if about.device == device
                && matches!(about.ask, GrantAsk::Look | GrantAsk::Control) =>
        {
            let picked = screen.map(|screen| Grants { screen, ..current });
            if picked.is_some_and(|next| grants_expand(current, next)) && !host.is_person_here(now)
            {
                CardResult::Wait
            } else if host.answer_wish(&about, picked, now) {
                CardResult::Ok
            } else {
                CardResult::Gone
            }
        }
        _ => CardResult::Gone,
    }
}

fn grants_expand(before: Grants, after: Grants) -> bool {
    let rank = |grant: ScreenGrant| match grant {
        ScreenGrant::Off => 0_u8,
        ScreenGrant::Look => 1,
        ScreenGrant::Control => 2,
    };
    (after.terminal && !before.terminal) || rank(after.screen) > rank(before.screen)
}

pub(crate) enum Msg {
    Open {
        conn: u64,
        way: Way,
        to: Outbox,
    },
    Line {
        conn: u64,
        line: Vec<u8>,
        peer: Option<String>,
    },
    IsNow {
        conn: u64,
        is: bool,
    },
    Closed {
        conn: u64,
    },
    /// There is a line to the machine that `conn` is for. `binding` and `at`: `None` over SSH.
    Opened {
        conn: u64,
        binding: Option<String>,
        at: Option<SocketAddr>,
    },
    /// The machine that `conn` is for says that nothing takes lines there.
    Refused {
        conn: u64,
    },
    /// `ssh` didn't get to it.
    Failed {
        conn: u64,
        why: Trouble,
    },
    /// Somebody looks at a chat there ([`Door::chat`]).
    Read {
        reader: u64,
        machine: String,
        chat: Id,
        wake: Arc<Notify>,
    },
    /// What is new for them.
    Tell {
        reader: u64,
        told: oneshot::Sender<Vec<Told>>,
    },
    Leave {
        reader: u64,
    },
    /// A terminal there comes on a screen here.
    Look {
        viewer: u64,
        look: TerminalLook,
        wake: Arc<Notify>,
    },
    TellTerminal {
        viewer: u64,
        told: oneshot::Sender<Vec<TerminalTold>>,
    },
    LeaveTerminal {
        viewer: u64,
    },
    /// [`Door::tries`].
    Try {
        machine: String,
    },
    /// [`Door::work`].
    Work {
        machine: String,
        opening: WorkOpening,
        number: u64,
        line: Box<dyn Line>,
        begun: oneshot::Sender<Result<(), BytesProblem>>,
    },
    LeaveWork {
        number: u64,
    },
    Use {
        view: String,
        act: TerminalThereAct,
        done: oneshot::Sender<bool>,
    },
    Act {
        machine: String,
        act: MachineAct,
        done: oneshot::Sender<Result<Came, String>>,
    },
    /// All before this was acted on.
    Settled {
        done: oneshot::Sender<()>,
    },
    Share {
        is_on: bool,
        done: oneshot::Sender<Result<(), Unsaved>>,
    },
    Answer {
        allow: bool,
        code: String,
        done: oneshot::Sender<Result<CardResult, Unsaved>>,
    },
    Remove {
        device: String,
        done: oneshot::Sender<Result<(), Unsaved>>,
    },
    Grant {
        device: String,
        terminal: bool,
        done: oneshot::Sender<Result<CardResult, Unsaved>>,
    },
    GrantScreen {
        device: String,
        screen: ScreenGrant,
        done: oneshot::Sender<Result<CardResult, Unsaved>>,
    },
    StopScreen {
        device: String,
        done: oneshot::Sender<()>,
    },
    AnswerWish {
        device: String,
        terminal: Option<bool>,
        done: oneshot::Sender<Result<CardResult, Unsaved>>,
    },
    AnswerScreenWish {
        device: String,
        screen: Option<ScreenGrant>,
        done: oneshot::Sender<Result<CardResult, Unsaved>>,
    },
    Connect {
        to: String,
        done: oneshot::Sender<bool>,
    },
    ConnectSsh {
        address: Address,
    },
    Confirm {
        allow: bool,
        code: String,
        done: oneshot::Sender<CardResult>,
    },
    /// A port stream's socket on this machine told [`Host`] something.
    HostPort {
        conn: u64,
        stream: i64,
        from: FromSocket,
    },
    /// A connection of one of this computer's forwarded sites wants something sent to its machine.
    SiteToMachine {
        machine: String,
        stream: i64,
        message: aere_wire::PortMessage,
    },
    /// A guest browser step's answer (or its question) goes to its machine.
    GuestRequest {
        machine: String,
        request: aere_wire::Request,
    },
    /// The guest browser's cards changed.
    Guests,
    Quit,
}

impl Door {
    pub fn open(settings: Settings, engine: Arc<dyn Engine>) -> Result<Self, KeyProblem> {
        Self::open_beside(settings, engine, watch::channel(Vec::new()).1)
    }

    /// `on_network`: what is known of others before it listens for them itself, if it does.
    pub(crate) fn open_beside(
        settings: Settings,
        engine: Arc<dyn Engine>,
        on_network: watch::Receiver<Vec<Seen>>,
    ) -> Result<Self, KeyProblem> {
        let here = (settings.name.clone(), settings.machine.kind.clone());
        let keys = KeyStore::open(&settings.folder)?;
        let identity = Arc::new(keys.identity()?);
        let kept = Kept::read(&settings.folder);
        let mut gate = Gate::new(
            identity.clone(),
            &settings.name,
            kept.devices.clone(),
            kept.is_sharing,
        );
        // One that can't be read says yes to nothing.
        let stamp = keys.grant_stamp().unwrap_or_else(|error| {
            tracing::error!(%error, "what devices may can't be checked, so none may anything");
            None
        });
        gate.read_grants(stamp.as_ref());
        let (to, from) = mpsc::channel(MAX_UNREAD);
        let seats = Seats::new(to.clone());
        let (status, status_out) = watch::channel(DoorStatus::default());
        let watchers = Arc::new(watch::Sender::new(Watchers::default()));
        let machines = Arc::new(watch::Sender::new(None));
        let works = Arc::new(watch::Sender::new(Vec::new()));
        let (is_looking, looking_out) = watch::channel(false);
        let (about, about_out) = watch::channel(None);
        let lines = Arc::new(Lines {
            identity: identity.clone(),
            seats: seats.clone(),
            is_looking: looking_out,
            about: about_out,
            tailscale: Tailscale::new(settings.tailscale.clone()),
            is_this_machine: settings.is_this_machine.clone(),
            strangers: Strangers::default(),
            tried: Tried::default(),
        });
        let mut others = Others::new(
            identity.clone(),
            &settings.name,
            &settings.machine.kind,
            seats.next.clone(),
            kept.places.clone(),
        );
        let host = Host::new(settings.machine.clone(), engine.clone(), gate);
        let sites = Sites::new(to.clone());
        let guests = Guests::new(engine.clone(), to.clone(), sites.clone());
        others.set_guests(guests.clone());
        let running = Running {
            settings,
            identity,
            keys,
            stamp: None,
            engine,
            host,
            others,
            lines,
            sites: sites.clone(),
            to: to.clone(),
            host_ports: HashMap::new(),
            boxes: HashMap::new(),
            links: JoinSet::new(),
            is_over: watch::Sender::new(false),
            on_network,
            on_tailscale: None,
            jobs: JoinSet::new(),
            moves: JoinSet::new(),
            changes: None,
            listening: None,
            listen_again: None,
            notices: None,
            is_looking,
            about,
            status,
            machines: machines.clone(),
            works: works.clone(),
            kept,
            is_saved: true,
            save_at: None,
            after: Vec::new(),
            networks: None,
            waits: None,
            problem: None,
        };
        let task = tokio::spawn(running.run(from, watchers.subscribe()));
        Ok(Self {
            to,
            here,
            seats,
            sites,
            guests,
            status: status_out,
            machines,
            works,
            watchers,
            task: tokio::sync::Mutex::new(Some(task)),
        })
    }

    pub fn status(&self) -> watch::Receiver<DoorStatus> {
        self.status.clone()
    }

    /// The page is open for as long as this is held.
    pub fn look(&self) -> Looking {
        Looking::new(&self.watchers, true)
    }

    /// Somebody sees the machines that this one opens: for as long as this is held, there are lines to them.
    pub fn watch(&self) -> Looking {
        Looking::new(&self.watchers, false)
    }

    /// What this machine tells the others it is called, and what it is.
    pub fn here(&self) -> &(String, String) {
        &self.here
    }

    /// The machines that this one opens, with their projects and chats. There are lines to them for as long as this is held.
    pub fn machines(&self) -> Machines {
        let mut all = self.machines.subscribe();
        all.mark_changed();
        let _looking = self.watch();
        Machines { all, _looking }
    }

    /// A chat of one of them, for one window. `chat` `None`: there is no such chat.
    pub async fn chat(&self, machine: &str, chat: &str) -> Option<ChatThere> {
        let chat: Id = chat.parse().ok()?;
        let reader = self.seats.next.fetch_add(1, Ordering::Relaxed);
        let wake = Arc::new(Notify::new());
        let reading = ChatThere {
            reader,
            to: self.to.clone(),
            wake: wake.clone(),
            last: None,
            _looking: self.watch(),
        };
        let machine = machine.to_owned();
        let read = Msg::Read {
            reader,
            machine,
            chat,
            wake,
        };
        self.to.send(read).await.ok()?;
        Some(reading)
    }

    /// The machines that agents could work on, now and whenever that changes. What they say of it is known only while there is a line to
    /// them ([`Self::watch`]).
    pub fn works(&self) -> watch::Receiver<Vec<WorkThere>> {
        self.works.subscribe()
    }

    /// Somebody wants to go to that machine now: if it couldn't be reached, it isn't waited longer before the next try. No more often than
    /// when a machine says that it is there.
    pub fn tries(&self, machine: &str) {
        let machine = machine.to_owned();
        // (With so much to do that this doesn't fit, it is tried as planned.)
        self.to.try_send(Msg::Try { machine }).ok();
    }

    /// An `ssh` to one of them, once an `sshd` there has spoken. There has to be a line to it. Dropped, what it runs there ends. Whoever
    /// calls it knows that the person allows it.
    pub async fn work(
        &self,
        machine: String,
        opening: WorkOpening,
    ) -> Result<impl Line + use<>, BytesProblem> {
        let number = self.seats.next.fetch_add(1, Ordering::Relaxed);
        let (ours, theirs) = tokio::io::duplex(Desk::MAX_PIECE);
        let line = WorkLine {
            line: ours,
            number,
            to: self.to.clone(),
            _looking: self.watch(),
        };
        let (begun, has_begun) = oneshot::channel();
        let work = Msg::Work {
            machine,
            opening,
            number,
            line: Box::new(theirs),
            begun,
        };
        self.to.send(work).await.map_err(|_| BytesProblem::Lost)?;
        has_begun.await.unwrap_or(Err(BytesProblem::Lost))?;
        Ok(line)
    }

    /// A terminal of one of them on a screen here, for as long as this is held. `None`: the door is closed.
    pub async fn terminal(&self, look: TerminalLook) -> Option<TerminalThere> {
        let viewer = self.seats.next.fetch_add(1, Ordering::Relaxed);
        let wake = Arc::new(Notify::new());
        let there = TerminalThere {
            viewer,
            to: self.to.clone(),
            wake: wake.clone(),
            _looking: self.watch(),
        };
        self.to.send(Msg::Look { viewer, look, wake }).await.ok()?;
        Some(there)
    }

    /// What the person does in the one whose [`TerminalLook::view`] this is. In the order it is called. False: it isn't there now.
    pub async fn use_terminal(&self, view: String, act: TerminalThereAct) -> bool {
        let (done, is_done) = oneshot::channel();
        self.to.send(Msg::Use { view, act, done }).await.ok();
        is_done.await.unwrap_or(false)
    }

    /// The port on this computer where `port` of `machine` is, and what to call it.
    async fn open_site(&self, machine: &str, port: u16, secure: bool) -> Result<Came, String> {
        let found = self
            .machines
            .borrow()
            .as_ref()
            .and_then(|all| all.iter().find(|one| one.id == machine).cloned());
        let Some(found) = found.filter(|one| one.is_on()) else {
            return Err("That machine isn\u{2019}t reachable now.".to_owned());
        };
        let local = self.sites.ensure(machine, port).await?;
        let scheme = if secure { "https" } else { "http" };
        Ok(Came::Page {
            url: format!("{scheme}://127.0.0.1:{local}/"),
            label: format!("localhost:{port} on {}", found.name),
        })
    }

    /// What the person does on one of them. `Err`: why it wasn't done, for them.
    pub async fn act(&self, machine: String, act: MachineAct) -> Result<Came, String> {
        if let MachineAct::OpenSite { port, secure } = &act {
            return self.open_site(&machine, *port, *secure).await;
        }
        if let MachineAct::AnswerBrowser { id, allow } = &act {
            return match self.guests.answer(&machine, id, *allow) {
                true => Ok(Came::Done),
                false => Err("It isn\u{2019}t asking any more.".to_owned()),
            };
        }
        let is_look = matches!(act, MachineAct::Folders { .. });
        let (done, is_done) = oneshot::channel();
        let act = Msg::Act { machine, act, done };
        self.to.send(act).await.ok();
        let came = async { is_done.await.unwrap_or_else(|_| Err(GONE.to_owned())) };
        if !is_look {
            return came.await;
        }
        let late = || Err("It took too long to answer.".to_owned());
        let came = tokio::time::timeout(FOLDERS_TIME, came).await;
        came.unwrap_or_else(|_| late())
    }

    /// Off: whoever is in is sent away. The devices stay in the list.
    pub async fn share(&self, is_on: bool) -> Result<(), Unsaved> {
        let (done, is_done) = oneshot::channel();
        self.to.send(Msg::Share { is_on, done }).await.ok();
        is_done.await.unwrap_or(Ok(()))
    }

    /// `code`: the digits the person saw.
    pub async fn answer(&self, allow: bool, code: String) -> Result<CardResult, Unsaved> {
        let (done, is_done) = oneshot::channel();
        self.to.send(Msg::Answer { allow, code, done }).await.ok();
        is_done.await.unwrap_or(Ok(CardResult::Gone))
    }

    pub async fn remove(&self, device: String) -> Result<(), Unsaved> {
        let (done, is_done) = oneshot::channel();
        self.to.send(Msg::Remove { device, done }).await.ok();
        is_done.await.unwrap_or(Ok(()))
    }

    /// What a device may besides opening projects, as the person says here.
    pub async fn grant(
        &self,
        device: String,
        may_use_terminal: bool,
    ) -> Result<CardResult, Unsaved> {
        let (done, is_done) = oneshot::channel();
        let grant = Msg::Grant {
            device,
            terminal: may_use_terminal,
            done,
        };
        self.to.send(grant).await.ok();
        is_done.await.unwrap_or(Ok(CardResult::Gone))
    }

    /// What a device may do with this computer's screen (Off, Look, Control).
    pub async fn grant_screen(
        &self,
        device: String,
        screen: ScreenGrant,
    ) -> Result<CardResult, Unsaved> {
        let (done, is_done) = oneshot::channel();
        let grant = Msg::GrantScreen {
            device,
            screen,
            done,
        };
        self.to.send(grant).await.ok();
        is_done.await.unwrap_or(Ok(CardResult::Gone))
    }

    /// Stop sharing this computer's screen with `device` immediately (20 s cooldown).
    pub async fn stop_screen(&self, device: String) {
        let (done, is_done) = oneshot::channel();
        self.to.send(Msg::StopScreen { device, done }).await.ok();
        is_done.await.ok();
    }

    /// The answer to [`DoorStatus::wish`] for a terminal. `may_use_terminal`: as it was picked there. `None`: Don't Allow.
    pub async fn answer_wish(
        &self,
        device: String,
        may_use_terminal: Option<bool>,
    ) -> Result<CardResult, Unsaved> {
        let (done, is_done) = oneshot::channel();
        let answer = Msg::AnswerWish {
            device,
            terminal: may_use_terminal,
            done,
        };
        self.to.send(answer).await.ok();
        is_done.await.unwrap_or(Ok(CardResult::Gone))
    }

    /// The answer to [`DoorStatus::wish`] for the screen (Look or Control). `None`: Don't Allow.
    pub async fn answer_screen_wish(
        &self,
        device: String,
        screen: Option<ScreenGrant>,
    ) -> Result<CardResult, Unsaved> {
        let (done, is_done) = oneshot::channel();
        let answer = Msg::AnswerScreenWish {
            device,
            screen,
            done,
        };
        self.to.send(answer).await.ok();
        is_done.await.unwrap_or(Ok(CardResult::Gone))
    }

    /// The person pressed Connect. `to`: the mark of a machine that was found ([`loft_protocol::DoorFound::sign`]), or the text of the
    /// code on another one's page. `false`: it is neither.
    pub async fn connect(&self, to: String) -> bool {
        let (done, is_done) = oneshot::channel();
        self.to.send(Msg::Connect { to, done }).await.ok();
        is_done.await.unwrap_or(false)
    }

    /// The person typed or picked what they use for SSH. `false`: it is no address.
    pub async fn connect_ssh(&self, address: &str) -> bool {
        let Some(address) = Address::read(address) else {
            return false;
        };
        self.to.send(Msg::ConnectSsh { address }).await.ok();
        true
    }

    /// Allow, or Don't Allow and Cancel, for the machine that is being connected. `code`: the digits the person saw.
    pub async fn confirm(&self, allow: bool, code: String) -> CardResult {
        let (done, is_done) = oneshot::channel();
        self.to.send(Msg::Confirm { allow, code, done }).await.ok();
        // The page may be closed then.
        is_done.await.unwrap_or(CardResult::Gone)
    }

    /// A connection that the system let in with the person's own login.
    pub async fn attach(&self) -> Option<Seat> {
        self.seats.take(Way::Ssh).await
    }

    /// Says goodbye to all who are in.
    pub async fn close(&self) {
        self.to.send(Msg::Quit).await.ok();
        if let Some(task) = self.task.lock().await.take() {
            task.await.ok();
        }
    }
}

/// [`Door::machines`].
pub struct Machines {
    all: watch::Receiver<Option<Vec<OtherMachine>>>,
    _looking: Looking,
}

impl Machines {
    /// All of them, now and then whenever something changes. `None`: the door is closed.
    pub async fn next(&mut self) -> Option<Vec<OtherMachine>> {
        loop {
            self.all.changed().await.ok()?;
            if let Some(all) = self.all.borrow_and_update().clone() {
                return Some(all);
            }
        }
    }
}

/// [`Door::chat`]. Dropped, that machine says nothing more of it.
pub struct ChatThere {
    reader: u64,
    to: mpsc::Sender<Msg>,
    wake: Arc<Notify>,
    last: Option<tokio::time::Instant>,
    _looking: Looking,
}

impl ChatThere {
    /// All of the chat, then what changes. `None`: the door is closed. Whoever takes long gets more at once, and nothing piles up.
    pub async fn next(&mut self) -> Option<Vec<Told>> {
        loop {
            self.wake.notified().await;
            if let Some(last) = self.last {
                tokio::time::sleep_until(last + CHAT_PAUSE).await;
            }
            let (told, is_told) = oneshot::channel();
            let reader = self.reader;
            self.to.send(Msg::Tell { reader, told }).await.ok()?;
            let told = is_told.await.ok()?;
            self.last = Some(tokio::time::Instant::now());
            if !told.is_empty() {
                return Some(told);
            }
        }
    }
}

impl Drop for ChatThere {
    fn drop(&mut self) {
        say_in_the_end(
            &self.to,
            Msg::Leave {
                reader: self.reader,
            },
        );
    }
}

/// [`Door::terminal`]. Dropped, it is off the screen, and goes on there.
pub struct TerminalThere {
    viewer: u64,
    to: mpsc::Sender<Msg>,
    wake: Arc<Notify>,
    _looking: Looking,
}

impl TerminalThere {
    /// What is new. `None`: the door is closed. While nobody asks, that machine waits.
    pub async fn next(&mut self) -> Option<Vec<TerminalTold>> {
        loop {
            self.wake.notified().await;
            let (told, is_told) = oneshot::channel();
            let viewer = self.viewer;
            self.to
                .send(Msg::TellTerminal { viewer, told })
                .await
                .ok()?;
            let told = is_told.await.ok()?;
            if !told.is_empty() {
                return Some(told);
            }
        }
    }
}

impl Drop for TerminalThere {
    fn drop(&mut self) {
        let viewer = self.viewer;
        say_in_the_end(&self.to, Msg::LeaveTerminal { viewer });
    }
}

/// [`Door::work`].
struct WorkLine {
    line: DuplexStream,
    number: u64,
    to: mpsc::Sender<Msg>,
    _looking: Looking,
}

impl AsyncRead for WorkLine {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        Pin::new(&mut self.line).poll_read(cx, buf)
    }
}

impl AsyncWrite for WorkLine {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.line).poll_write(cx, buf)
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.line).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.line).poll_shutdown(cx)
    }
}

impl Drop for WorkLine {
    fn drop(&mut self) {
        let number = self.number;
        say_in_the_end(&self.to, Msg::LeaveWork { number });
    }
}

/// For what is dropped: the host may be busy just now, and has to hear this.
fn say_in_the_end(to: &mpsc::Sender<Msg>, msg: Msg) {
    if let Err(mpsc::error::TrySendError::Full(msg)) = to.try_send(msg)
        && let Ok(runtime) = tokio::runtime::Handle::try_current()
    {
        let to = to.clone();
        runtime.spawn(async move { to.send(msg).await });
    }
}

pub struct Looking {
    watchers: Arc<watch::Sender<Watchers>>,
    is_page: bool,
}

impl Looking {
    fn new(watchers: &Arc<watch::Sender<Watchers>>, is_page: bool) -> Self {
        watchers.send_modify(|count| {
            count.all += 1;
            count.pages += usize::from(is_page);
        });
        Self {
            watchers: watchers.clone(),
            is_page,
        }
    }
}

impl Drop for Looking {
    fn drop(&mut self) {
        self.watchers.send_modify(|count| {
            count.all -= 1;
            count.pages -= usize::from(self.is_page);
        });
    }
}

/// What a line is told.
pub(crate) enum ToLine {
    Line(Vec<u8>),
    /// [`Seat::is_now`] answers it.
    Welcome {
        peer: String,
    },
    Asked,
    End,
}

/// The way to one line, with what waits for it.
#[derive(Clone)]
pub(crate) struct Outbox {
    to: mpsc::UnboundedSender<ToLine>,
    waiting: Arc<AtomicUsize>,
}

impl Outbox {
    /// False: it is gone, or takes too little.
    fn send(&self, say: ToLine) -> bool {
        if let ToLine::Line(line) = &say {
            let before = self.waiting.fetch_add(line.len(), Ordering::Relaxed);
            if before > 0 && before + line.len() > MAX_WAITING {
                return false;
            }
        }
        self.to.send(say).is_ok()
    }
}

/// Where a line gets its place at the [`Host`].
#[derive(Clone)]
pub(crate) struct Seats {
    to: mpsc::Sender<Msg>,
    next: Arc<AtomicU64>,
}

impl Seats {
    fn new(to: mpsc::Sender<Msg>) -> Self {
        let next = Arc::new(AtomicU64::new(1));
        Self { to, next }
    }

    pub async fn take(&self, way: Way) -> Option<Seat> {
        let conn = self.next.fetch_add(1, Ordering::Relaxed);
        let (seat, to) = self.seat(conn);
        self.to.send(Msg::Open { conn, way, to }).await.ok()?;
        Some(seat)
    }

    /// `conn`: a new number.
    fn seat(&self, conn: u64) -> (Seat, Outbox) {
        let (to_line, told) = mpsc::unbounded_channel();
        let waiting = Arc::new(AtomicUsize::new(0));
        let to = Outbox {
            to: to_line,
            waiting: waiting.clone(),
        };
        let seat = Seat {
            conn,
            to: self.to.clone(),
            told,
            waiting,
            taken: 0,
        };
        (seat, to)
    }
}

/// One use of this machine by another one. Dropped, it is over.
pub struct Seat {
    conn: u64,
    to: mpsc::Sender<Msg>,
    told: mpsc::UnboundedReceiver<ToLine>,
    waiting: Arc<AtomicUsize>,
    /// Bytes that were taken from `told` and may not be sent yet.
    taken: usize,
}

impl Seat {
    /// A line that came from there. `peer`: whose the line is now. Waits while there is much to do.
    pub(crate) async fn hear(&self, line: Vec<u8>, peer: Option<String>) {
        let conn = self.conn;
        self.to.send(Msg::Line { conn, line, peer }).await.ok();
    }

    /// The same for one from [`Door::attach`].
    pub async fn hear_line(&self, line: Vec<u8>) {
        self.hear(line, None).await;
    }

    pub(crate) async fn is_now(&self, is: bool) {
        let conn = self.conn;
        self.to.send(Msg::IsNow { conn, is }).await.ok();
    }

    pub(crate) async fn opened(&self, binding: String, at: SocketAddr) {
        let (conn, binding, at) = (self.conn, Some(binding), Some(at));
        self.to.send(Msg::Opened { conn, binding, at }).await.ok();
    }

    pub(crate) async fn opened_over_ssh(&self) {
        let opened = Msg::Opened {
            conn: self.conn,
            binding: None,
            at: None,
        };
        self.to.send(opened).await.ok();
    }

    pub(crate) async fn failed(&self, why: Trouble) {
        let conn = self.conn;
        self.to.send(Msg::Failed { conn, why }).await.ok();
    }

    /// A machine is there, and nothing of Aere's.
    pub(crate) async fn refused(&self) {
        let conn = self.conn;
        self.to.send(Msg::Refused { conn }).await.ok();
    }

    /// Whatever [`Self::hear`] leads to is there now.
    pub(crate) async fn is_settled(&self) {
        let (done, is_done) = oneshot::channel();
        self.to.send(Msg::Settled { done }).await.ok();
        is_done.await.ok();
    }

    pub(crate) async fn next(&mut self) -> Option<ToLine> {
        let told = self.told.recv().await?;
        Some(self.took(told))
    }

    pub(crate) fn next_now(&mut self) -> Option<ToLine> {
        let told = self.told.try_recv().ok()?;
        Some(self.took(told))
    }

    fn took(&mut self, told: ToLine) -> ToLine {
        if let ToLine::Line(line) = &told {
            self.taken += line.len();
        }
        told
    }

    /// The next line to send there. `None`: it is over, close it.
    pub async fn next_line(&mut self) -> Option<Vec<u8>> {
        self.sent();
        loop {
            match self.next().await? {
                ToLine::Line(line) => return Some(line),
                ToLine::End => return None,
                ToLine::Welcome { .. } | ToLine::Asked => {}
            }
        }
    }

    /// All that was taken until now is sent.
    pub(crate) fn sent(&mut self) {
        let taken = std::mem::take(&mut self.taken);
        self.waiting.fetch_sub(taken, Ordering::Relaxed);
    }
}

impl Drop for Seat {
    fn drop(&mut self) {
        say_in_the_end(&self.to, Msg::Closed { conn: self.conn });
    }
}

struct Listening {
    port: u16,
    /// Dropped, or `true`: nobody new comes in, and those who are left go.
    stop: watch::Sender<bool>,
    task: JoinHandle<()>,
}

struct Running {
    settings: Settings,
    identity: Arc<Identity>,
    keys: KeyStore,
    /// What devices may is signed with it, and it isn't on the disk yet.
    stamp: Option<GrantStamp>,
    engine: Arc<dyn Engine>,
    host: Host,
    others: Others,
    lines: Arc<Lines>,
    sites: Arc<Sites>,
    /// To tell this task itself about what happened outside it.
    to: mpsc::Sender<Msg>,
    /// The sockets behind this machine's port streams, by connection and stream.
    host_ports: HashMap<(u64, i64), mpsc::UnboundedSender<ToSocket>>,
    boxes: HashMap<u64, Outbox>,
    /// The lines that this machine made.
    links: JoinSet<()>,
    is_over: watch::Sender<bool>,
    /// Who says on the network where they are.
    on_network: watch::Receiver<Vec<Seen>>,
    /// While the page is open.
    on_tailscale: Option<(watch::Receiver<Vec<OnTailscale>>, JoinSet<()>)>,
    jobs: JoinSet<Done>,
    /// Bytes on their way between a program here and another machine.
    moves: JoinSet<WorkMoved>,
    changes: Option<BoxStream<'static, Change>>,
    listening: Option<Listening>,
    listen_again: Option<Instant>,
    notices: Option<Notices>,
    is_looking: watch::Sender<bool>,
    about: watch::Sender<Option<Nearby>>,
    status: watch::Sender<DoorStatus>,
    /// `None`: nobody looks at them.
    machines: Arc<watch::Sender<Option<Vec<OtherMachine>>>>,
    works: Arc<watch::Sender<Vec<WorkThere>>>,
    /// As it is on the disk.
    kept: Kept,
    is_saved: bool,
    save_at: Option<Instant>,
    after: Vec<After>,
    /// What networks this machine is on, and when it looked.
    networks: Option<(Now, Vec<if_addrs::Interface>)>,
    /// Until when no new device may ask, by both clocks.
    waits: Option<(Instant, i64)>,
    problem: Option<String>,
}

fn now() -> Now {
    let unix = SystemTime::now().duration_since(UNIX_EPOCH);
    Now {
        steady: Instant::now(),
        unix: unix.map_or(0, |since| since.as_secs().cast_signed()),
    }
}

impl Running {
    async fn run(mut self, mut from: mpsc::Receiver<Msg>, mut watchers: watch::Receiver<Watchers>) {
        self.follow();
        self.act();
        self.show();
        loop {
            let deadline = self
                .host
                .deadline()
                .into_iter()
                .chain(self.others.deadline())
                .chain(self.listen_again)
                .chain(self.save_at)
                .chain(self.look_again())
                .min();
            // Whether something changed that the page shows, or where this machine is found.
            let mut is_about_door = true;
            tokio::select! {
                msg = from.recv() => match msg {
                    None | Some(Msg::Quit) => break,
                    Some(msg) => {
                        is_about_door = !matches!(
                            msg,
                            Msg::Line { .. }
                                | Msg::HostPort { .. }
                                | Msg::SiteToMachine { .. }
                                | Msg::GuestRequest { .. }
                                | Msg::Read { .. }
                                | Msg::Tell { .. }
                                | Msg::Leave { .. }
                                | Msg::Act { .. }
                                | Msg::Look { .. }
                                | Msg::TellTerminal { .. }
                                | Msg::LeaveTerminal { .. }
                                | Msg::Try { .. }
                                | Msg::Work { .. }
                                | Msg::LeaveWork { .. }
                                | Msg::Use { .. }
                        );
                        self.take(msg);
                    }
                },
                Some(done) = self.jobs.join_next() => {
                    is_about_door = false;
                    self.catch_up();
                    match done {
                        Ok(done) => self.host.done(done, now()),
                        // What it says itself may be somebody's words.
                        Err(error) => {
                            let is_panic = error.is_panic();
                            tracing::error!(is_panic, "a device's request broke");
                        }
                    }
                }
                Some(moved) = self.moves.join_next() => {
                    is_about_door = false;
                    // (One that broke leaves its program without an answer, and that is seen there.)
                    if let Ok(moved) = moved {
                        self.others.work_moved(moved);
                    }
                }
                Some(change) = async {
                    match &mut self.changes {
                        Some(changes) => Some(changes.next().await),
                        None => std::future::pending().await,
                    }
                } => {
                    is_about_door = false;
                    match change {
                        Some(change) => self.host.changed(change, now()),
                        None => self.changes = None,
                    }
                }
                Ok(()) = watchers.changed() => {}
                Some(_) = self.links.join_next() => is_about_door = false,
                Ok(()) = self.on_network.changed() => self.look_at_network(),
                Ok(()) = async {
                    match &mut self.on_tailscale {
                        Some((found, _)) => found.changed().await,
                        None => std::future::pending().await,
                    }
                } => {}
                () = async {
                    match deadline {
                        Some(at) => tokio::time::sleep_until(at.into()).await,
                        None => std::future::pending().await,
                    }
                } => {
                    let is_now = |at: &mut Instant| *at <= Instant::now();
                    is_about_door = self.listen_again.take_if(is_now).is_some()
                        || self.look_again().is_some_and(|mut at| is_now(&mut at));
                    if self.save_at.take_if(is_now).is_some() {
                        is_about_door |= !self.is_saved;
                        self.write();
                    }
                    self.host.tick(now());
                    self.others.tick(&mut self.host.gate, now());
                }
            }
            let looks = *watchers.borrow_and_update();
            self.others
                .set_wanted(looks.all > 0, &self.host.gate, now());
            let is_open = looks.pages > 0;
            if is_open != *self.is_looking.borrow() {
                self.is_looking.send_replace(is_open);
                self.host.gate.set_looking(is_open);
                self.networks = None;
                self.look_on_tailscale(is_open);
                if !is_open {
                    self.others.page_closed(&mut self.host.gate, now());
                }
                is_about_door = true;
            }
            is_about_door |= self.act();
            if is_about_door {
                self.follow();
                self.act();
                self.show();
            }
            for after in std::mem::take(&mut self.after) {
                after(if self.is_saved { Ok(()) } else { Err(Unsaved) });
            }
        }
        self.host.quit(now());
        self.others.quit(&mut self.host.gate, now());
        self.act();
        if self.save_at.is_some() {
            self.write();
        }
        if let Some(notices) = self.notices.take() {
            notices.stop().await;
        }
        if let Some(listening) = self.listening.take() {
            // Those who were in still get their goodbye.
            listening.stop.send_replace(true);
            listening.task.await.ok();
        }
        self.is_over.send_replace(true);
        let rest = async { while self.links.join_next().await.is_some() {} };
        tokio::time::timeout(net::LEAVE_TIME, rest).await.ok();
    }

    /// One that couldn't be reached may be there now.
    fn look_at_network(&mut self) {
        for seen in self.on_network.borrow_and_update().iter() {
            self.others.is_seen(&seen.sign, now());
        }
    }

    fn look_on_tailscale(&mut self, is_open: bool) {
        self.on_tailscale = is_open.then(|| {
            let (to, found) = watch::channel(Vec::new());
            let mut task = JoinSet::new();
            task.spawn(finder::look(self.lines.clone(), to));
            (found, task)
        });
    }

    /// The machines that could be connected now.
    fn ready(&self) -> Vec<Found> {
        if !*self.is_looking.borrow() {
            return Vec::new();
        }
        let own = sign_of(self.identity.id());
        let known: HashSet<_> = self.others.fine().map(|one| sign_of(&one.id)).collect();
        let is_known = |sign: &str| sign == own || known.contains(sign);
        finder::ready(&self.on_network.borrow(), &self.tailscale(), is_known)
    }

    /// How it stands with the one with this mark.
    fn before(&self, sign: &str) -> Option<DoorBefore> {
        let is_it = |id: &str| sign_of(id) == sign;
        if let Some(place) = self.others.places().iter().find(|one| is_it(&one.id)) {
            return Some(match self.others.is_one_way(&place.id) {
                true => DoorBefore::OneWay,
                false => DoorBefore::Ended,
            });
        }
        let mut devices = self.host.gate.devices().iter();
        devices
            .any(|one| is_it(&one.id))
            .then_some(DoorBefore::OneWay)
    }

    fn tailscale(&self) -> Vec<OnTailscale> {
        let found = self.on_tailscale.as_ref();
        found.map_or_else(Vec::new, |(found, _)| found.borrow().clone())
    }

    fn connect(&mut self, to: &str) -> bool {
        let found = match Invite::read(to) {
            Some(Ok(invite)) => Some(Found {
                name: invite.name,
                kind: invite.kind,
                sign: invite.sign,
                route: invite.route,
            }),
            Some(Err(_)) => None,
            None => self.ready().into_iter().find(|one| one.sign == to),
        };
        let own = sign_of(self.identity.id());
        let Some(found) = found.filter(|found| found.sign != own) else {
            return false;
        };
        self.others.connect(found, &mut self.host.gate, now());
        true
    }

    /// All that the engine said until now.
    fn catch_up(&mut self) {
        while let Some(changes) = &mut self.changes {
            // Without tokio's allowance, which would end it halfway.
            let next = tokio::task::unconstrained(changes.next());
            match next.now_or_never() {
                Some(Some(change)) => self.host.changed(change, now()),
                _ => return,
            }
        }
    }

    fn confirm_if_here(&mut self, allow: bool, code: &str, now: Now) -> CardResult {
        let guarded = confirm_guard(allow, self.host.is_person_here(now));
        if guarded != CardResult::Ok {
            return guarded;
        }
        self.others.answer(allow, code, &mut self.host.gate, now);
        CardResult::Ok
    }

    fn take(&mut self, msg: Msg) {
        let now = now();
        match msg {
            Msg::Open { conn, way, to } => {
                self.boxes.insert(conn, to);
                self.host.open(conn, way, now);
            }
            Msg::Line { conn, line, .. } if self.others.has(conn) => {
                self.others.heard(conn, &line, &mut self.host.gate, now);
            }
            Msg::Opened { conn, binding, at } => {
                let gate = &mut self.host.gate;
                self.others.opened(conn, binding, at, gate, now);
            }
            Msg::Failed { conn, why } => {
                self.others.failed(conn, why, &mut self.host.gate, now);
            }
            Msg::ConnectSsh { address } => {
                self.others.connect_ssh(address, &mut self.host.gate, now);
            }
            Msg::Refused { conn } => self.others.refused(conn, &mut self.host.gate, now),
            Msg::Read {
                reader,
                machine,
                chat,
                wake,
            } => {
                let mut devices = self.host.gate.devices().iter();
                let device = devices.find(|device| device.id == machine);
                let own = self
                    .others
                    .places()
                    .iter()
                    .find(|place| place.id == machine);
                let own = own.and_then(|place| place.over_ssh.as_ref());
                let name = device.map(|device| device.name.clone());
                let name = name.or_else(|| own.map(|it| it.name.clone()));
                let name = name.as_deref().unwrap_or("the other machine");
                self.others
                    .read(reader, (machine, name), chat, wake, now.steady);
            }
            Msg::Tell { reader, told } => {
                let new = self.others.tell(reader, now.unix.saturating_mul(1_000));
                told.send(new).ok();
            }
            Msg::Leave { reader } => self.others.leave(reader),
            Msg::Look { viewer, look, wake } => self.others.look(viewer, look, wake, now.steady),
            Msg::TellTerminal { viewer, told } => {
                told.send(self.others.tell_terminal(viewer)).ok();
            }
            Msg::LeaveTerminal { viewer } => self.others.leave_terminal(viewer),
            Msg::Work {
                machine,
                opening,
                number,
                line,
                begun,
            } => self.others.work(&machine, &opening, (number, line), begun),
            Msg::Try { machine } => self.others.tries(&machine, now),
            Msg::LeaveWork { number } => self.others.leave_work(number),
            Msg::Use { view, act, done } => {
                done.send(self.others.use_terminal(&view, act)).ok();
            }
            Msg::Act { machine, act, done } => self.others.act(&machine, act, done, now.steady),
            Msg::Settled { done } => {
                self.act();
                done.send(()).ok();
            }
            Msg::Line { conn, line, peer } => self.host.heard(conn, &line, peer.as_deref(), now),
            Msg::IsNow { conn, is } => self.host.is_now(conn, is, now),
            Msg::Closed { conn } => {
                self.boxes.remove(&conn);
                self.closed(conn);
            }
            Msg::HostPort { conn, stream, from } => {
                self.host.port_from_socket(conn, stream, from, now);
            }
            Msg::SiteToMachine {
                machine,
                stream,
                message,
            } => {
                if !self.others.port_message(&machine, stream, message) {
                    self.sites.forget(&machine, stream);
                }
            }
            Msg::GuestRequest { machine, request } => {
                self.others.say_wire(&machine, &request);
            }
            Msg::Guests => {}
            Msg::Connect { to, done } => {
                done.send(self.connect(&to)).ok();
            }
            Msg::Confirm { allow, code, done } => {
                let result = self.confirm_if_here(allow, &code, now);
                done.send(result).ok();
            }
            Msg::Share { is_on, done } => {
                self.host.share(is_on, now);
                self.after.push(Box::new(|saved| {
                    done.send(saved).ok();
                }));
            }
            Msg::Answer { allow, code, done } => {
                let result = if allow && !self.host.is_person_here(now) {
                    CardResult::Wait
                } else if self.host.answer(allow, &code, now) {
                    CardResult::Ok
                } else {
                    CardResult::Gone
                };
                self.after.push(Box::new(move |saved| {
                    done.send(saved.map(|()| result)).ok();
                }));
            }
            Msg::Remove { device, done } => {
                self.others.remove(&device);
                self.sites.forget_machine(&device);
                self.host.remove(&device, now);
                self.after.push(Box::new(|saved| {
                    done.send(saved).ok();
                }));
            }
            Msg::Grant {
                device,
                terminal,
                done,
            } => {
                let current = self.host.gate.grants(&device);
                let grants = Grants {
                    terminal,
                    ..current
                };
                let result = if grants_expand(current, grants) && !self.host.is_person_here(now) {
                    CardResult::Wait
                } else if self.host.grant(&device, grants, now) {
                    CardResult::Ok
                } else {
                    CardResult::Gone
                };
                self.after.push(Box::new(move |saved| {
                    done.send(saved.map(|()| result)).ok();
                }));
            }
            Msg::GrantScreen {
                device,
                screen,
                done,
            } => {
                let current = self.host.gate.grants(&device);
                let grants = Grants { screen, ..current };
                let result = if grants_expand(current, grants) && !self.host.is_person_here(now) {
                    CardResult::Wait
                } else if self.host.grant(&device, grants, now) {
                    CardResult::Ok
                } else {
                    CardResult::Gone
                };
                self.after.push(Box::new(move |saved| {
                    done.send(saved.map(|()| result)).ok();
                }));
            }
            Msg::StopScreen { device, done } => {
                self.host.stop_screen(&device, now);
                done.send(()).ok();
            }
            Msg::AnswerWish {
                device,
                terminal,
                done,
            } => {
                let result = answer_wish_for_host(&mut self.host, device, terminal, now);
                self.after.push(Box::new(move |saved| {
                    done.send(saved.map(|()| result)).ok();
                }));
            }
            Msg::AnswerScreenWish {
                device,
                screen,
                done,
            } => {
                let result = answer_screen_wish_for_host(&mut self.host, device, screen, now);
                self.after.push(Box::new(move |saved| {
                    done.send(saved.map(|()| result)).ok();
                }));
            }
            Msg::Quit => {}
        }
    }

    fn closed(&mut self, conn: u64) {
        if self.others.has(conn) {
            self.others.closed(conn, &mut self.host.gate, now());
        } else {
            self.host.closed(conn, now());
        }
    }

    /// Returns whether the devices changed, who is in, or how a machine is reached.
    fn act(&mut self) -> bool {
        let mut has_changed = false;
        loop {
            let all = self.host.take_out(now());
            let ours = self.others.take_out();
            for job in self.others.take_jobs() {
                self.moves.spawn(job);
            }
            if all.is_empty() && ours.is_empty() {
                return has_changed;
            }
            for one in ours {
                has_changed |= !matches!(one, Do::Send { .. });
                self.act_on(one);
            }
            for out in all {
                match out {
                    Out::Send { conn, line } => self.tell(conn, ToLine::Line(line)),
                    Out::Welcome { conn, peer } => self.tell(conn, ToLine::Welcome { peer }),
                    Out::Next(next) => self.others.next(next, &mut self.host.gate, now()),
                    Out::Mutual { device, about } => {
                        let gate = &self.host.gate;
                        self.others.is_mutual(&device, about, gate, now());
                    }
                    Out::Asked { conn } => {
                        has_changed = true;
                        self.tell(conn, ToLine::Asked);
                    }
                    Out::End { conn } => {
                        self.tell(conn, ToLine::End);
                        self.boxes.remove(&conn);
                    }
                    Out::Save => {
                        has_changed = true;
                        self.others.follow(&self.host.gate, now());
                        self.save();
                    }
                    Out::Show => has_changed = true,
                    Out::Start(job) | Out::Move(job) => {
                        self.jobs.spawn(job);
                    }
                    Out::Follow(true) => self.changes = Some(self.engine.follow()),
                    Out::Follow(false) => self.changes = None,
                    Out::PortOpen { conn, stream, port } => {
                        let (control, from_host) = mpsc::unbounded_channel();
                        self.host_ports.insert((conn, stream), control);
                        let (from_socket, mut arrivals) = mpsc::channel::<FromSocket>(16);
                        let to = self.to.clone();
                        tokio::spawn(async move {
                            while let Some(from) = arrivals.recv().await {
                                let msg = Msg::HostPort { conn, stream, from };
                                if to.send(msg).await.is_err() {
                                    break;
                                }
                            }
                        });
                        tokio::spawn(crate::host::run_socket(port, from_host, from_socket));
                    }
                    Out::PortWrite {
                        conn,
                        stream,
                        bytes,
                    } => {
                        if let Some(control) = self.host_ports.get(&(conn, stream)) {
                            control.send(ToSocket::Write(bytes)).ok();
                        }
                    }
                    Out::PortCredit {
                        conn,
                        stream,
                        count,
                    } => {
                        if let Some(control) = self.host_ports.get(&(conn, stream)) {
                            control.send(ToSocket::Credit(count)).ok();
                        }
                    }
                    Out::PortShut {
                        conn,
                        stream,
                        problem,
                    } => {
                        if let Some(control) = self.host_ports.get(&(conn, stream)) {
                            control.send(ToSocket::Shut(problem)).ok();
                        }
                        if problem.is_some() {
                            self.host_ports.remove(&(conn, stream));
                        }
                    }
                    Out::PortGone { conn, stream } => {
                        self.host_ports.remove(&(conn, stream));
                    }
                }
            }
        }
    }

    fn act_on(&mut self, one: Do) {
        match one {
            Do::Dial { conn, mut there } => {
                let (seat, to) = self.lines.seats.seat(conn);
                self.boxes.insert(conn, to);
                let (near, far) = (self.on_network.borrow().clone(), self.tailscale());
                let (lines, is_over) = (self.lines.clone(), self.is_over.subscribe());
                if let Some(address) = there.ssh {
                    let ssh = self.settings.ssh.clone();
                    self.links.spawn(ssh::reach(address, seat, ssh, is_over));
                    return;
                }
                there.routes.extend(finder::ways(&there.sign, &near, &far));
                self.links.spawn(net::reach(there, seat, lines, is_over));
            }
            Do::Send { conn, line } => self.tell(conn, ToLine::Line(line)),
            Do::Welcome { conn, peer } => self.tell(conn, ToLine::Welcome { peer }),
            Do::End { conn } => {
                self.tell(conn, ToLine::End);
                self.boxes.remove(&conn);
            }
            Do::IsAt { sign, there } => self.lines.tried.is_it(&sign, there),
            Do::Save => self.save(),
            Do::LetInAnew { device } => self.host.is_let_in_anew(&device, now()),
            Do::Refuse { guest } => self.host.refuse(guest, Refusal::TryLater, now()),
            Do::SitePort {
                machine,
                stream,
                message,
            } => self.sites.hear(&machine, stream, message),
            Do::Changed => {}
        }
    }

    fn tell(&mut self, conn: u64, say: ToLine) {
        if self.boxes.get(&conn).is_some_and(|to| !to.send(say)) {
            // Without its box it hears that it is over, and says so after what it has said already.
            self.boxes.remove(&conn);
        }
    }

    /// Only what is different: whoever knocks and isn't let in costs the disk nothing, and whoever says something new all the time little.
    fn save(&mut self) {
        let kept = self.to_keep();
        let is_granted = self.host.gate.has_unsigned_grants();
        if kept == self.kept && !is_granted {
            return;
        }
        if !is_granted && kept.who() == self.kept.who() {
            let is_moved = kept.places != self.kept.places;
            let pause = if is_moved { PLACES_PAUSE } else { TIMES_PAUSE };
            let at = Instant::now() + pause;
            self.save_at = Some(self.save_at.map_or(at, |old| old.min(at)));
        } else {
            self.write();
        }
    }

    fn to_keep(&self) -> Kept {
        Kept {
            is_sharing: self.host.gate.is_sharing(),
            devices: self.host.gate.devices().to_vec(),
            places: self.others.places().to_vec(),
        }
    }

    /// The stamp first: with the new one on the disk nothing counts that was signed before, whatever becomes of the list.
    fn write_all(&mut self) -> Result<Kept, String> {
        if let Some(stamp) = self.host.gate.sign_grants() {
            self.stamp = Some(stamp);
        }
        if let Some(stamp) = &self.stamp {
            let saved = self.keys.save_grant_stamp(stamp);
            saved.map_err(|error| error.to_string())?;
            self.stamp = None;
        }
        let kept = self.to_keep();
        let saved = kept.write(&self.settings.folder);
        saved.map_err(|error| error.to_string())?;
        Ok(kept)
    }

    fn write(&mut self) {
        let saved = self.write_all();
        self.is_saved = saved.is_ok();
        match saved {
            Ok(kept) => {
                self.kept = kept;
                self.save_at = None;
            }
            Err(error) => {
                tracing::error!(%error, "the list of devices couldn't be saved");
                self.save_at = Some(Instant::now() + SAVE_PAUSE);
            }
        }
    }

    fn look_again(&self) -> Option<Instant> {
        self.listening.as_ref()?;
        self.networks
            .as_ref()
            .map(|(at, _)| at.steady + NETWORKS_PAUSE)
    }

    /// Listens while somebody may come, and says where.
    fn follow(&mut self) {
        let is_looking = *self.is_looking.borrow();
        let gate = &self.host.gate;
        let has_direct = gate.devices().iter().any(|device| device.is_direct);
        // The page may be closed while one is still being connected.
        let is_connecting = gate.asking().is_some()
            || gate.unconfirmed().is_some()
            || *gate.pairing() != Pairing::Idle;
        let is_wanted = is_looking || is_connecting || gate.is_sharing() && has_direct;
        if !is_wanted {
            self.listening = None;
            self.listen_again = None;
            self.notices = None;
            self.problem = None;
        } else if self.listening.is_none() && self.listen_again.is_none() {
            let listening = net::listen(&self.settings.ports)
                .and_then(|listener| Ok((listener.local_addr()?.port(), listener)));
            match listening {
                Ok((port, listener)) => {
                    let (stop, is_over) = watch::channel(false);
                    let lines = self.lines.clone();
                    let task = tokio::spawn(net::accept(listener, lines, is_over));
                    self.listening = Some(Listening { port, stop, task });
                    self.problem = None;
                }
                Err(error) => {
                    tracing::warn!(%error, "no port for devices");
                    self.listen_again = Some(Instant::now() + PORT_PAUSE);
                    self.problem =
                        Some("Other programs use the ports for this. It tries again soon.".into());
                }
            }
        }
        self.say_where(is_looking);
    }

    fn say_where(&mut self, is_looking: bool) {
        let Some(listening) = &self.listening else {
            self.about.send_replace(None);
            return self.is_at(None);
        };
        let port = listening.port;
        let now = now();
        let old = self
            .networks
            .take_if(|(at, _)| now.steady >= at.steady + NETWORKS_AGE);
        // The steady clock may stand still for that long.
        let has_slept = old.is_some_and(|(at, _)| now.unix - at.unix > SLEPT);
        let look = || (now, if_addrs::get_if_addrs().unwrap_or_default());
        let (_, networks) = self.networks.get_or_insert_with(look);
        let (addresses, places) = (nearby::addresses(networks), nearby::places(networks));
        let sign = sign_of(self.identity.id());
        let about = Nearby {
            name: self.settings.name.clone(),
            kind: self.settings.machine.kind.clone(),
            sign,
            addresses: Some(nearby::numbers(&addresses)),
            port: Some(port),
        };
        let addresses = nearby::route(&addresses);
        let route = Route { addresses, port };
        let route = Some(route).filter(|route| !route.addresses.is_empty());
        self.is_at(route);
        if has_slept {
            self.others.network_changed(now);
        }
        self.about.send_replace(Some(about.clone()));
        if self.settings.is_announced {
            let notice = Notice::new(about, port, places, is_looking);
            let search = Search {
                is_for_all: is_looking,
                signs: self.others.looked_for().collect(),
            };
            if let Some(notices) = &self.notices {
                notices.look_for(search);
                return notices.change(notice);
            }
            match Notices::say(notice, self.lines.tried.clone()) {
                Ok(notices) => {
                    notices.look_for(search);
                    self.on_network = notices.seen();
                    self.notices = Some(notices);
                }
                // Found by its addresses all the same.
                Err(error) => {
                    tracing::warn!(%error, "this machine can't be announced on the network");
                }
            }
        }
    }

    /// This machine is reached there now, and others may be reached otherwise.
    fn is_at(&mut self, route: Option<Route>) {
        let has_moved = self.host.route != route;
        self.others.moved(route.clone());
        self.host.moved(route, now());
        if has_moved {
            self.others.network_changed(now());
        }
    }

    fn show(&mut self) {
        let now = now();
        let full = self.host.gate.full_until(now);
        if full != self.waits.map(|(at, _)| at) {
            let unix = |at: Instant| {
                let left = at.saturating_duration_since(now.steady).as_secs();
                now.unix + left.cast_signed() + 1
            };
            self.waits = full.map(|at| (at, unix(at)));
        }
        let gate = &self.host.gate;
        let is_looking = *self.is_looking.borrow();
        let invite = self.host.route.clone().filter(|_| is_looking).map(|route| {
            let sign = sign_of(self.identity.id());
            let machine = &self.settings.machine;
            Invite::new(
                self.settings.name.clone(),
                machine.kind.clone(),
                sign,
                route,
            )
            .text()
        });
        let screen_grant = |grant: ScreenGrant| match grant {
            ScreenGrant::Off => DoorScreenGrant::Off,
            ScreenGrant::Look => DoorScreenGrant::Look,
            ScreenGrant::Control => DoorScreenGrant::Control,
        };
        let device = |device: &Allowed| {
            let grants = gate.grants(&device.id);
            DoorDevice {
                id: device.id.clone(),
                name: self
                    .others
                    .name_of(&device.id)
                    .unwrap_or(&device.name)
                    .to_owned(),
                is_phone: device.kind == DeviceKind::Phone,
                allowed_at: device.allowed_at,
                last_seen: device.last_seen,
                is_here: self.host.is_here(&device.id),
                may_use_terminal: grants.terminal,
                uses_terminal: self.host.uses_terminal(&device.id),
                screen_grant: screen_grant(grants.screen),
                views_screen: self.host.views_screen(&device.id),
                used_at: device.last_used,
                old_name: device.old_name().map(str::to_owned),
                machine: self.others.machine(&device.id),
            }
        };
        let places = self.others.fine().filter_map(|one| one.route.as_ref());
        let mut known: HashSet<_> = places.flat_map(|route| route.addresses.clone()).collect();
        let over_ssh = self.others.places().iter().filter_map(|one| one.address());
        known.extend(over_ssh.map(|address| address.host().to_owned()));
        let is_known = |address: &str| known.contains(address);
        let has_direct = gate.devices().iter().any(|device| device.is_direct);
        let before = |sign: &str| self.before(sign);
        let status = DoorStatus {
            name: self.settings.name.clone(),
            kind: self.settings.machine.kind.clone(),
            is_answering: self.listening.is_some() && gate.is_sharing() && has_direct,
            is_offline: is_looking && self.listening.is_some() && self.host.route.is_none(),
            is_sharing: gate.is_sharing(),
            lets_in: gate.is_sharing() && !gate.devices().is_empty(),
            is_looking,
            port: self.listening.as_ref().map(|it| it.port),
            invite,
            devices: gate.devices().iter().map(device).collect(),
            asking: gate.asking().map(|asking| DoorAsking {
                name: asking.name.clone(),
                is_phone: asking.kind == DeviceKind::Phone,
                code: asking.code.clone(),
                unasked_from: asking.unasked_from.clone(),
                is_over_ssh: !asking.is_direct,
            }),
            wish: self.host.wish().and_then(|wish| {
                let known = gate.devices().iter().find(|one| one.id == wish.device)?;
                let kind = match wish.ask {
                    GrantAsk::Terminal => DoorWishKind::Terminal,
                    GrantAsk::Look => DoorWishKind::Look,
                    GrantAsk::Control => DoorWishKind::Control,
                };
                Some(DoorWish {
                    device: wish.device.clone(),
                    name: known.name.clone(),
                    old_name: known.old_name().map(str::to_owned),
                    is_phone: known.kind == DeviceKind::Phone,
                    kind,
                })
            }),
            screen_shares: self
                .host
                .screen_shares()
                .into_iter()
                .map(|share| DoorScreenShare {
                    device: share.device,
                    name: share.name,
                    display: share.display,
                    is_controlled: share.is_controlled,
                })
                .collect(),
            screen_offered: self.engine.screen().is_offered(),
            screen_allowed: self.engine.screen().is_allowed(),
            control_allowed: self.engine.screen().may_control(),
            full_until: self.waits.map(|(_, unix)| unix),
            problem: match self.is_saved {
                true => self.problem.clone(),
                false => Some(Unsaved.to_string()),
            },
            found: finder::list(&self.ready(), &self.tailscale(), is_known, before),
            connecting: self.others.connecting(gate),
        };
        self.status.send_if_modified(|shown| {
            let is_new = *shown != status;
            *shown = status;
            is_new
        });
        self.show_machines();
        let devices = gate.devices();
        let name_of = |id: &str| {
            let known = devices.iter().find(|one| one.id == id);
            known.map(|one| (one.name.as_str(), one.old_name()))
        };
        let works = self.others.works(name_of);
        self.works.send_if_modified(|shown| {
            let is_new = *shown != works;
            *shown = works;
            is_new
        });
    }

    fn show_machines(&self) {
        let machines = (self.machines.receiver_count() > 0).then(|| {
            // Asking the system for its networks takes no time.
            let networks = if_addrs::get_if_addrs().unwrap_or_default();
            let own = nearby::addresses(&networks);
            {
                let here = &self.settings.name;
                self.others.machines(self.host.gate.devices(), &own, here)
            }
        });
        self.machines.send_if_modified(|shown| {
            let is_new = *shown != machines;
            *shown = machines;
            is_new
        });
    }
}

/// What stays when the engine ends.
#[derive(Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct Kept {
    is_sharing: bool,
    /// Each with the voucher of this machine's key: one that another program put in is asked about like any other.
    devices: Vec<Allowed>,
    /// Where those are that this machine opens too. Whoever is there has to prove that it is the device.
    places: Vec<Place>,
}

impl Kept {
    const FILE: &str = "devices.json";

    /// Without what may be lost: when each was here, and where it was. (One over SSH is nowhere else.)
    fn who(&self) -> Self {
        let mut who = self.clone();
        who.places.retain(|place| place.over_ssh.is_some());
        for place in &mut who.places {
            place.route = None;
            place.projects.clear();
        }
        for device in &mut who.devices {
            device.last_seen = 0;
            device.last_used = None;
        }
        who
    }

    fn read(folder: &Path) -> Self {
        let Ok(kept) = std::fs::read(folder.join(Self::FILE)) else {
            return Self::default();
        };
        serde_json::from_slice(&kept).unwrap_or_else(|error| {
            tracing::warn!(line = error.line(), "the list of devices can't be read");
            Self::default()
        })
    }

    fn write(&self, folder: &Path) -> std::io::Result<()> {
        // In a file of its own first: one that is cut short would forget them all.
        let new = folder.join("devices.json.new");
        std::fs::remove_file(&new).ok();
        let mut options = std::fs::File::options();
        options.write(true).create_new(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        let mut file = options.open(&new)?;
        file.write_all(&serde_json::to_vec(self)?)?;
        file.sync_all()?;
        std::fs::rename(new, folder.join(Self::FILE))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::reach::OverSsh;

    /// Another machine may say all the time where it is. A device that is new or gone is written at once.
    #[test]
    fn only_who_may_come_in_is_worth_the_disk_at_once() {
        let device = Allowed {
            id: "a key".into(),
            name: "Laptop".into(),
            voucher: "a voucher".into(),
            kind: DeviceKind::Mac,
            allowed_at: 1,
            last_seen: 1,
            is_direct: true,
            is_unconfirmed: false,
            first_name: None,
            grants: None,
            grant_voucher: None,
            last_used: None,
        };
        let kept = Kept {
            is_sharing: true,
            devices: vec![device],
            places: Vec::new(),
        };
        let mut later = kept.clone();
        later.devices[0].last_seen = 2;
        later.places.push(Place {
            id: "a key".into(),
            kind: "linux".into(),
            route: None,
            name: None,
            projects: Vec::new(),
            over_ssh: None,
        });
        assert!(later != kept && later.who() == kept.who());
        for change in [
            |kept: &mut Kept| kept.is_sharing = false,
            |kept: &mut Kept| kept.devices.clear(),
            |kept: &mut Kept| kept.devices[0].name.push('!'),
            |kept: &mut Kept| {
                kept.places.push(Place {
                    id: "another key".into(),
                    kind: "linux".into(),
                    route: None,
                    name: None,
                    projects: Vec::new(),
                    over_ssh: Some(OverSsh::default()),
                });
            },
        ] {
            let mut new = kept.clone();
            change(&mut new);
            assert!(new.who() != kept.who());
        }
    }

    #[test]
    fn one_that_takes_too_little_gets_no_more() {
        let (to, mut told) = mpsc::unbounded_channel();
        let waiting = Arc::new(AtomicUsize::new(MAX_WAITING - 1));
        let to = Outbox {
            to,
            waiting: waiting.clone(),
        };
        assert!(to.send(ToLine::Line(vec![b'x'])));
        assert!(!to.send(ToLine::Line(vec![b'x'])));
        assert!(to.send(ToLine::End), "it still hears that it is over");
        assert!(matches!(told.try_recv(), Ok(ToLine::Line(_))));
        assert!(matches!(told.try_recv(), Ok(ToLine::End)));
        // One line of any length goes when nothing else waits.
        waiting.store(0, Ordering::Relaxed);
        assert!(to.send(ToLine::Line(vec![b'x'; 10])));
    }
}
