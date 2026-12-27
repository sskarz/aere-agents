//! Does what the [`Host`] says: it has the lines, the clock, the file and the tasks.

use std::collections::HashMap;
use std::io::Write as _;
use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use aere_secure::{Allowed, Gate, Identity, Invite, KeyProblem, KeyStore, Now, Way, sign_of};
use aere_wire::{DeviceKind, Nearby, Route};
use futures::stream::BoxStream;
use futures::{FutureExt as _, StreamExt as _};
use loft_protocol::{DoorAsking, DoorDevice, DoorStatus};
use serde::{Deserialize, Serialize};
use tokio::sync::{mpsc, oneshot, watch};
use tokio::task::{JoinHandle, JoinSet};

use crate::engine::{Change, Engine};
use crate::host::{Done, Host, Machine, Out};
use crate::nearby::{self, Notice, Notices};
use crate::net::{self, Lines, Strangers};
use crate::tailscale::{FindProgram, Tailscale};

/// The ports, the first that is free: devices look at these.
pub const PORTS: [u16; 4] = [47_370, 47_371, 47_372, 47_373];
/// All of them are taken: again in a while.
const PORT_PAUSE: Duration = Duration::from_secs(30);
/// What waits for one line to be sent. More: it is gone, and the device comes back.
const MAX_WAITING: usize = 4 * aere_wire::MAX_LINE_BYTES;
/// Lines that wait to be answered, of all devices together. After that they aren't read.
const MAX_UNREAD: usize = 64;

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
    /// [`crate::is_this_machine`].
    pub is_this_machine: Arc<dyn Fn(IpAddr) -> bool + Send + Sync>,
}

/// Where devices come in. Nobody does until the person opens its page.
pub struct Door {
    to: mpsc::Sender<Msg>,
    seats: Seats,
    status: watch::Receiver<DoorStatus>,
    /// How many pages are open.
    pages: Arc<watch::Sender<usize>>,
    task: tokio::sync::Mutex<Option<JoinHandle<()>>>,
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
    Share {
        is_on: bool,
        done: oneshot::Sender<()>,
    },
    Answer {
        allow: bool,
        code: String,
        done: oneshot::Sender<bool>,
    },
    Remove {
        device: String,
        done: oneshot::Sender<()>,
    },
    Quit,
}

impl Door {
    pub fn open(settings: Settings, engine: Arc<dyn Engine>) -> Result<Self, KeyProblem> {
        let identity = Arc::new(KeyStore::open(&settings.folder)?.identity()?);
        let kept = Kept::read(&settings.folder);
        let gate = Gate::new(
            identity.clone(),
            &settings.name,
            kept.devices,
            kept.is_sharing,
        );
        let (to, from) = mpsc::channel(MAX_UNREAD);
        let seats = Seats::new(to.clone());
        let (status, status_out) = watch::channel(DoorStatus::default());
        let pages = Arc::new(watch::Sender::new(0));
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
        });
        let host = Host::new(settings.machine.clone(), engine.clone(), gate);
        let running = Running {
            settings,
            identity,
            engine,
            host,
            lines,
            boxes: HashMap::new(),
            jobs: JoinSet::new(),
            changes: None,
            listening: None,
            listen_again: None,
            notices: None,
            is_looking,
            about,
            status,
            is_saved: true,
            problem: None,
        };
        let task = tokio::spawn(running.run(from, pages.subscribe()));
        Ok(Self {
            to,
            seats,
            status: status_out,
            pages,
            task: tokio::sync::Mutex::new(Some(task)),
        })
    }

    pub fn status(&self) -> watch::Receiver<DoorStatus> {
        self.status.clone()
    }

    /// The page is open for as long as this is held.
    pub fn look(&self) -> Looking {
        self.pages.send_modify(|count| *count += 1);
        Looking(self.pages.clone())
    }

    /// Off: whoever is in is sent away. The devices stay in the list.
    pub async fn share(&self, is_on: bool) {
        let (done, is_done) = oneshot::channel();
        self.to.send(Msg::Share { is_on, done }).await.ok();
        is_done.await.ok();
    }

    /// `code`: the digits the person saw. False: that device isn't asking any more.
    pub async fn answer(&self, allow: bool, code: String) -> bool {
        let (done, is_done) = oneshot::channel();
        self.to.send(Msg::Answer { allow, code, done }).await.ok();
        is_done.await.unwrap_or(false)
    }

    pub async fn remove(&self, device: String) {
        let (done, is_done) = oneshot::channel();
        self.to.send(Msg::Remove { device, done }).await.ok();
        is_done.await.ok();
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

pub struct Looking(Arc<watch::Sender<usize>>);

impl Drop for Looking {
    fn drop(&mut self) {
        self.0.send_modify(|count| *count -= 1);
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
        let (to_line, told) = mpsc::unbounded_channel();
        let waiting = Arc::new(AtomicUsize::new(0));
        let to = Outbox {
            to: to_line,
            waiting: waiting.clone(),
        };
        self.to.send(Msg::Open { conn, way, to }).await.ok()?;
        Some(Seat {
            conn,
            to: self.to.clone(),
            told,
            waiting,
            taken: 0,
        })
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

    pub(crate) async fn next(&mut self) -> Option<ToLine> {
        let told = self.told.recv().await?;
        if let ToLine::Line(line) = &told {
            self.taken += line.len();
        }
        Some(told)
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
        let (conn, to) = (self.conn, self.to.clone());
        // The host may be busy just now, and has to hear this.
        if let Err(mpsc::error::TrySendError::Full(msg)) = to.try_send(Msg::Closed { conn })
            && let Ok(runtime) = tokio::runtime::Handle::try_current()
        {
            runtime.spawn(async move { to.send(msg).await });
        }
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
    engine: Arc<dyn Engine>,
    host: Host,
    lines: Arc<Lines>,
    boxes: HashMap<u64, Outbox>,
    jobs: JoinSet<Done>,
    changes: Option<BoxStream<'static, Change>>,
    listening: Option<Listening>,
    listen_again: Option<Instant>,
    notices: Option<Notices>,
    is_looking: watch::Sender<bool>,
    about: watch::Sender<Option<Nearby>>,
    status: watch::Sender<DoorStatus>,
    is_saved: bool,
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
    async fn run(mut self, mut from: mpsc::Receiver<Msg>, mut pages: watch::Receiver<usize>) {
        self.follow();
        self.act();
        self.show();
        loop {
            let deadline = self
                .host
                .deadline()
                .into_iter()
                .chain(self.listen_again)
                .min();
            // Whether something changed that the page shows, or where this machine is found.
            let mut is_about_door = true;
            tokio::select! {
                msg = from.recv() => match msg {
                    None | Some(Msg::Quit) => break,
                    Some(msg) => {
                        is_about_door = !matches!(msg, Msg::Line { .. });
                        self.take(msg);
                    }
                },
                Some(done) = self.jobs.join_next() => {
                    is_about_door = false;
                    self.catch_up();
                    match done {
                        Ok(done) => self.host.done(done, now()),
                        Err(error) => tracing::error!(%error, "a device's request broke"),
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
                Ok(()) = pages.changed() => {}
                () = async {
                    match deadline {
                        Some(at) => tokio::time::sleep_until(at.into()).await,
                        None => std::future::pending().await,
                    }
                } => {
                    is_about_door = self.listen_again.take_if(|at| *at <= Instant::now()).is_some();
                    self.host.tick(now());
                }
            }
            let is_open = *pages.borrow_and_update() > 0;
            if is_open != *self.is_looking.borrow() {
                self.is_looking.send_replace(is_open);
                self.host.gate.set_looking(is_open);
            }
            is_about_door |= self.act();
            if is_about_door {
                self.follow();
                self.act();
                self.show();
            }
        }
        self.host.quit(now());
        self.act();
        if let Some(listening) = self.listening.take() {
            // Those who were in still get their goodbye.
            listening.stop.send_replace(true);
            listening.task.await.ok();
        }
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

    fn take(&mut self, msg: Msg) {
        let now = now();
        match msg {
            Msg::Open { conn, way, to } => {
                self.boxes.insert(conn, to);
                self.host.open(conn, way, now);
            }
            Msg::Line { conn, line, peer } => self.host.heard(conn, &line, peer.as_deref(), now),
            Msg::IsNow { conn, is } => self.host.is_now(conn, is, now),
            Msg::Closed { conn } => {
                self.boxes.remove(&conn);
                self.host.closed(conn, now);
            }
            Msg::Share { is_on, done } => {
                self.host.share(is_on, now);
                done.send(()).ok();
            }
            Msg::Answer { allow, code, done } => {
                done.send(self.host.answer(allow, &code, now)).ok();
            }
            Msg::Remove { device, done } => {
                self.host.remove(&device, now);
                done.send(()).ok();
            }
            Msg::Quit => {}
        }
    }

    /// Returns whether the devices changed, or who is in.
    fn act(&mut self) -> bool {
        let mut has_changed = false;
        loop {
            let all = self.host.take_out(now());
            if all.is_empty() {
                return has_changed;
            }
            for out in all {
                match out {
                    Out::Send { conn, line } => self.tell(conn, ToLine::Line(line)),
                    Out::Welcome { conn, peer } => self.tell(conn, ToLine::Welcome { peer }),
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
                        self.save();
                    }
                    Out::Start(job) => {
                        self.jobs.spawn(job);
                    }
                    Out::Follow(true) => self.changes = Some(self.engine.follow()),
                    Out::Follow(false) => self.changes = None,
                }
            }
        }
    }

    fn tell(&mut self, conn: u64, say: ToLine) {
        if self.boxes.get(&conn).is_some_and(|to| !to.send(say)) {
            // Without its box it hears that it is over.
            self.boxes.remove(&conn);
            self.host.closed(conn, now());
        }
    }

    fn save(&mut self) {
        let kept = Kept {
            is_sharing: self.host.gate.is_sharing(),
            devices: self.host.gate.devices().to_vec(),
        };
        let saved = kept.write(&self.settings.folder);
        if let Err(error) = &saved {
            tracing::error!(%error, "the list of devices couldn't be saved");
        }
        self.is_saved = saved.is_ok();
    }

    /// Listens while somebody may come, and says where.
    fn follow(&mut self) {
        let is_looking = *self.is_looking.borrow();
        let gate = &self.host.gate;
        let has_direct = gate.devices().iter().any(|device| device.is_direct);
        let is_wanted = is_looking || gate.is_sharing() && has_direct;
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
            return self.host.moved(None, now());
        };
        let (port, addresses) = (listening.port, nearby::addresses());
        let sign = sign_of(self.identity.id());
        let about = Nearby {
            name: self.settings.name.clone(),
            kind: self.settings.machine.kind.clone(),
            sign: sign.clone(),
            addresses: Some(nearby::numbers(&addresses)),
            port: Some(port),
        };
        let addresses = nearby::route(&addresses);
        let route = Route { addresses, port };
        let route = Some(route).filter(|route| !route.addresses.is_empty());
        self.host.moved(route, now());
        self.about.send_replace(Some(about.clone()));
        if self.settings.is_announced {
            let about = is_looking.then_some(about);
            let notice = Notice { sign, port, about };
            let said = match &mut self.notices {
                Some(notices) => notices.change(notice),
                None => Notices::say(notice).map(|notices| self.notices = Some(notices)),
            };
            if let Err(error) = said {
                // Found by its addresses all the same.
                tracing::warn!(%error, "this machine can't be announced on the network");
            }
        }
    }

    fn show(&self) {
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
        let device = |device: &Allowed| DoorDevice {
            id: device.id.clone(),
            name: device.name.clone(),
            is_phone: device.kind == DeviceKind::Phone,
            allowed_at: device.allowed_at,
            last_seen: device.last_seen,
            is_here: self.host.is_here(&device.id),
        };
        let unsaved = "The list of devices couldn\u{2019}t be saved. Is the disk full?";
        let status = DoorStatus {
            is_sharing: gate.is_sharing(),
            is_looking,
            port: self.listening.as_ref().map(|it| it.port),
            invite,
            devices: gate.devices().iter().map(device).collect(),
            asking: gate.asking().map(|asking| DoorAsking {
                name: asking.name.clone(),
                is_phone: asking.kind == DeviceKind::Phone,
                code: asking.code.clone(),
                unasked_from: asking.unasked_from.clone(),
            }),
            problem: match self.is_saved {
                true => self.problem.clone(),
                false => Some(unsaved.into()),
            },
        };
        self.status.send_if_modified(|shown| {
            let is_new = *shown != status;
            *shown = status;
            is_new
        });
    }
}

/// What stays when the engine ends.
#[derive(Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct Kept {
    is_sharing: bool,
    /// Each with the voucher of this machine's key: one that another program put in is asked about like any other.
    devices: Vec<Allowed>,
}

impl Kept {
    const FILE: &str = "devices.json";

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
