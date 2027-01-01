// Changed for Aere Agents.
//! What a device that came in sees and does. Nothing here has a socket, a clock or a task: what happened comes in, what to do goes out
//! ([`Out`]). `door.rs` does it.

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use aere_secure::{GREETING_TIME, Gate, Guest, Next, Now, Step, Way};
use aere_wire::{
    About, AgentSettings, AlertOffer, Artifact, ArtifactAsk, ArtifactCard, ArtifactEdit,
    ArtifactItem, ArtifactState, Card, CardKind, ChatEdit, Desk, DeviceKind, Ending, Event,
    FileState, FolderChange, GrantState, Greeting, Id, KeyAnswer, KeyChange, Mark, Media,
    MediaState, NextAgent, Note, NoteChange, NoteGroup, Notes, Numbered, ONLY_ON_THE_HOST, Plugins,
    PortMessage, PortProblem, Presses, ProjectChange, ProjectSettings, Projects, QueueEdit,
    Refusal, Request as Asked, Route, SettingChange, SignIn, SmallPicture, Stream, Terminal,
    Thread as Row, phone_may_press,
};
use futures::FutureExt as _;
use futures::future::BoxFuture;
use loft_protocol::project_models::Seat;
use loft_protocol::{
    AccountState, AgentRead, AgentsMay, ErrorBody, Event as EngineEvent, ForkKind, HarnessId,
    HarnessStatus, ProjectId, Request, Response, RuntimeRequest, SlashCommandInfo, Snapshot,
    Thread, ThreadId, ThreadStatus, Topic,
};

use crate::agents::{self, Agent, Picker};
use crate::artifacts::{self, Served};
use crate::asks::{Answer, Answered, NOT_WAITING, READ_TIME, Waiting};
use crate::chat::{LiveChat, engine_id, machine_id, wire_id};
use crate::engine::{Change, Engine};
use crate::files::Files;
use crate::folders;
use crate::jobs::{
    self, GONE, Message, NO_AGENT, NO_PROJECT, Next as NextInChat, Offers, PROBE_TIME, Place,
    Problem, Start, Typed,
};
use crate::kept::{AGAIN_PAUSE, Kept, Looked};
use crate::notes;
use crate::pipe::Moved;
use crate::plugins::{self, Logos};
use crate::settings;
use crate::setup::{self, Change as Setup, NOT_OPEN};
use crate::text::{agent_name, one_line};
use crate::work::Work;

mod grants;
mod ports;
mod screen;
mod shells;
mod works;

pub(crate) use grants::{Wish, may_open_port};
pub(crate) use ports::{FromSocket, ToSocket, run_socket};

/// Lines of one that hasn't been let in yet.
const MAX_EARLY_LINES: usize = 4;
const MAX_WATCHED: usize = 8;
/// Presses of one device that may wait while another is done.
const MAX_QUEUED: usize = 100;
/// Folders and files asked for at once on one connection.
const MAX_LOOKS: usize = 8;
/// Connections of one device. It has one or two; one more takes the place of the oldest.
const MAX_OF_DEVICE: usize = 4;
/// Changes of a chat, and of the list, are sent together.
const CHAT_PAUSE: Duration = Duration::from_millis(100);
const LIST_PAUSE: Duration = Duration::from_millis(300);
/// A device that lost its connection comes back and asks for what it missed.
const STREAM_LIFETIME: Duration = Duration::from_secs(600);
/// For one project's notes, or what was made in it.
const LOOK_TIME: Duration = Duration::from_secs(30);
/// All notes go in one line, which may be 8 MB. Quotes and the like take twice their bytes there.
const MAX_NOTES_BYTES: usize = 3 << 20;
const PRESS_TIME: Duration = Duration::from_secs(120);
/// A newer version of a plugin comes from the web, maybe after others.
const PLUGIN_TIME: Duration = Duration::from_secs(900);
/// How often agents are looked for, and asked about their limits.
const AGENTS_PAUSE: Duration = Duration::from_secs(600);
const LIMITS_PAUSE: Duration = Duration::from_secs(240);

const NOT_ALLOWED: &str = "That machine doesn't let this one in any more.";
const CANT: &str = "That machine can't do that.";
/// Of an artifact. A longer name isn't cut, it is something else.
const MAX_TITLE_BYTES: usize = 10_000;
const TOO_LONG: &str = "That message is too long.";
const COORDINATOR_STAYS: &str = "A project's own chat goes with its project.";

/// About this machine.
#[derive(Clone, Debug)]
pub struct Machine {
    /// The version of Aere Agents.
    pub app: String,
    /// "mac", "linux", "windows".
    pub kind: String,
    pub home: PathBuf,
    /// Where files from devices lie until they went into a message. Nobody else's.
    pub received: PathBuf,
}

pub(crate) enum Out {
    /// `line`: a [`Greeting`] or a [`Numbered`].
    Send {
        conn: u64,
        line: Vec<u8>,
    },
    /// The person is being asked about it: it may wait.
    Asked {
        conn: u64,
    },
    /// Ask the line whether it is this peer's ([`aere_secure::DirectLine::is_now`]), and tell [`Host::is_now`].
    Welcome {
        conn: u64,
        peer: String,
    },
    /// After what was sent.
    End {
        conn: u64,
    },
    /// The gate's devices, and whether it shares.
    Save,
    /// Something is different that the person here sees of the devices.
    Show,
    /// What the gate wants done with the machine that is being connected from here.
    Next(Next),
    /// This machine may open that one too, which says where it is.
    Mutual {
        device: String,
        about: About,
    },
    Start(BoxFuture<'static, Done>),
    /// The same for what takes as long as a program does.
    Move(BoxFuture<'static, Done>),
    /// Begin to say what changes in the engine, or stop.
    Follow(bool),
    /// A port stream was opened: connect to this machine's loopback port.
    PortOpen {
        conn: u64,
        stream: i64,
        port: u16,
    },
    /// Bytes the device sent for the socket.
    PortWrite {
        conn: u64,
        stream: i64,
        bytes: Vec<u8>,
    },
    /// The device took this many bytes, so the socket may read this many more.
    PortCredit {
        conn: u64,
        stream: i64,
        count: usize,
    },
    /// The device sends nothing more (`None`), or the stream is over (`Some`).
    PortShut {
        conn: u64,
        stream: i64,
        problem: Option<PortProblem>,
    },
    /// Forget the socket task of this stream.
    PortGone {
        conn: u64,
        stream: i64,
    },
}

/// What came of an [`Out::Start`].
pub(crate) enum Done {
    /// The number says which look it was: one from before some changes were lost is too old.
    Work(u64, Result<(Snapshot, Vec<RuntimeRequest>), ErrorBody>),
    Chat(u64, ThreadId, Result<Snapshot, ErrorBody>),
    Press {
        device: String,
        id: String,
        problem: Problem,
        fresh: Option<Fresh>,
    },
    Look {
        conn: u64,
        event: Event,
    },
    Status(HarnessId, Option<HarnessStatus>),
    Again {
        agent: HarnessId,
        what: Again,
        status: Option<HarnessStatus>,
        /// `None`: it wasn't asked that.
        sign_in: Option<Option<AccountState>>,
    },
    Offers(HarnessId, u64, Offers, Option<Vec<SlashCommandInfo>>),
    Limits(HarnessId, Option<serde_json::Value>),
    Notes(u64, Looked<Note>),
    Artifacts(u64, Looked<ArtifactItem>),
    Setups(u64, Looked<ProjectSettings>),
    Plugins(HarnessId, Option<Plugins>),
    Picture(u64, plugins::Pictured),
    Shell(shells::Opened),
    /// The `sshd` for this stream, or why there is none.
    WorkBegun((u64, i64), works::Begun),
    WorkMoved((u64, i64), Moved),
    /// So many bytes went into a terminal, from this stream.
    Typed(Id, (u64, i64), usize),
    /// One encoded picture from a screen capture handle.
    ScreenPicture((u64, i64), u64, Option<aere_wire::Picture>),
    /// A screen capture handle stopped unexpectedly (`true`: user pressed OS Stop).
    ScreenEnded((u64, i64), u64, bool),
    /// Result of a remote Copy request on a screen stream, tagged with `(turn, control_gen)`.
    ScreenCopied((u64, i64), u64, u64, Option<String>),
    Glanced,
}

/// What is asked of an agent that was looked at already.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Again {
    /// Only how it is signed in ([`Agent::sign_in`]).
    SignIn,
    All,
}

/// A list as it is after a press changed it. A device hears it before the answer: until then it shows what it wants it to be.
pub(crate) enum Fresh {
    Notes(ProjectId, Vec<Note>),
    Artifacts(ProjectId, Vec<ArtifactItem>),
    /// How new chats begin.
    Settings,
    Setup(ProjectId, ProjectSettings),
    Plugins(HarnessId, Plugins),
    /// Nothing is: the device was taken out before it was begun.
    NotBegun,
}

pub(crate) struct Host {
    machine: Machine,
    engine: Arc<dyn Engine>,
    pub gate: Gate,
    conns: BTreeMap<u64, Conn>,
    devices: HashMap<String, Device>,
    files: Arc<Mutex<Files>>,
    work: Work,
    state: Follow,
    live: HashMap<ThreadId, Live>,
    /// Chats that a device waits for, and what changed since they were asked for.
    coming: HashMap<ThreadId, Coming>,
    agents: BTreeMap<String, Agent>,
    looked_for_agents: Option<Instant>,
    /// When this machine's own numbers were asked for last.
    asked_limits: HashMap<String, Instant>,
    /// Those that [`Done::Status`] is waited for.
    looking_for: usize,
    /// One agent that is looked at again, each once at a time. With what is looked at once more after it, when it changed meanwhile.
    looks_again: HashMap<String, Option<Again>>,
    /// How often agents were asked for their models.
    asked_models: u64,
    /// Of the last look at the engine's projects or a chat.
    look: u64,
    /// Where this machine is reached without SSH, if it is.
    pub route: Option<Route>,
    list_at: Option<Instant>,
    chats_at: Option<Instant>,
    /// When the engine couldn't say its projects and chats.
    look_again: Option<Instant>,
    begins: jobs::Begins,
    /// Whoever holds it is changing one of the person's keys.
    puts_key: Arc<tokio::sync::Mutex<()>>,
    removes_key: Arc<tokio::sync::Mutex<()>>,
    notes: Kept<Note>,
    artifacts: Kept<ArtifactItem>,
    /// How the projects that a phone has open are set up, but for the models: one of each.
    setups: Kept<ProjectSettings>,
    /// What the agents have that phones look at.
    plugins: plugins::Followed,
    plugin_turns: plugins::Turns,
    logos: Logos,
    served: Arc<Mutex<Served>>,
    wishes: grants::Wishes,
    screens: screen::Screens,
    shells: shells::Rooms,
    ports: ports::Rooms,
    works: works::Works,
    out: Vec<Out>,
}

#[derive(PartialEq)]
enum Follow {
    No,
    /// Changes come already, and wait for what they change.
    Coming(u64, Vec<Arc<loft_protocol::EventEnvelope>>),
    Here,
}

struct Conn {
    is_direct: bool,
    /// Its number at the gate.
    guest: u64,
    /// When it came, or was let in.
    since: Instant,
    who: Who,
    /// The person is being asked about it.
    is_asked_about: bool,
    /// The number of the last event.
    n: i64,
    early: usize,
    watches: VecDeque<Watch>,
    looks: usize,
    projects: Option<Projects>,
    /// Lists that were sent, so that the same isn't sent again.
    said: HashMap<(Said, String, Option<Id>), Event>,
    follows_notes: bool,
    notes: Option<Notes>,
    /// The page with how agents work is open there, and as it was said last.
    follows_settings: bool,
    settings: Option<AgentSettings>,
    /// The project whose settings it asked for last.
    setup: Option<setup::Follows>,
    /// The agent whose plugins and skills are open there, and what it heard of them last.
    follows_plugins: Option<HarnessId>,
    plugins: Option<Plugins>,
    pictures: plugins::Told,
    /// How far the sign-ins that its phone began are, as it heard last.
    sign_ins: Vec<SignIn>,
    artifacts: HashMap<Id, Arc<Vec<ArtifactItem>>>,
    /// Those it asked about, by the chat that names them. It hears when one changes.
    named: HashMap<Id, HashSet<Id>>,
    /// The streams it opened: terminals, and what its agents run here.
    desk: Desk,
    /// The terminals here, and what it may, as it heard them last.
    shells: Option<Vec<Terminal>>,
    grants: Option<GrantState>,
}

impl Conn {
    /// It doesn't wait for a person, but for the other machine.
    fn may_be_late(&self) -> bool {
        !matches!(self.who, Who::In(..)) && !self.is_asked_about
    }
}

enum Who {
    Greets(Box<Guest>),
    /// The gate let it in, the line is asked whether it still is that one's.
    Enters(String, DeviceKind),
    In(String, DeviceKind),
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Said {
    Options,
    Commands,
    Usage,
}

struct Watch {
    chat: Id,
    thread: ThreadId,
    have: Option<Mark>,
    most: Option<i64>,
}

#[derive(Default)]
struct Device {
    presses: Presses,
    queue: VecDeque<Press>,
    /// Being done.
    doing: HashSet<String>,
    /// The chats that some of them are to begin.
    begins: HashMap<String, Id>,
    /// The one from the queue that is being done.
    busy: Option<String>,
}

struct Press {
    id: String,
    asked: Asked,
    is_phone: bool,
    /// When it came, if what is asked could have been read on its connection by then. A message that is sent again as soon as a lost
    /// connection is back was written to something else.
    read: Option<Now>,
}

struct Live {
    chat: LiveChat,
    stream: Stream,
    is_changed: bool,
    unwatched: Option<Instant>,
}

#[derive(Default)]
struct Coming {
    look: u64,
    changes: Vec<Change>,
    is_for: Vec<u64>,
}

enum Begun {
    Done(Problem),
    Job(BoxFuture<'static, (Problem, Option<Fresh>)>),
}

impl Begun {
    fn no(why: &str) -> Self {
        Self::Done(Some(why.to_owned()))
    }

    fn job(job: impl Future<Output = Problem> + Send + 'static) -> Self {
        Self::Job(job.map(|problem| (problem, None)).boxed())
    }
}

impl Host {
    pub fn new(machine: Machine, engine: Arc<dyn Engine>, gate: Gate) -> Self {
        // Release any mouse buttons or modifier keys left held down by a previous crashed run.
        let screen = engine.screen();
        let mut screens = screen::Screens::default();
        if screen.is_offered() && screen.may_control() && !screen.let_go_of_leftovers() {
            screens.mark_leftovers_pending();
        }
        let agents = engine.agents().into_iter();
        Self {
            files: Arc::new(Mutex::new(Files::new(machine.received.clone()))),
            agents: agents
                .map(|kind| (kind.to_string(), Agent::default()))
                .collect(),
            machine,
            engine,
            gate,
            conns: BTreeMap::new(),
            devices: HashMap::new(),
            work: Work::default(),
            state: Follow::No,
            live: HashMap::new(),
            coming: HashMap::new(),
            looked_for_agents: None,
            asked_limits: HashMap::new(),
            looking_for: 0,
            looks_again: HashMap::new(),
            asked_models: 0,
            look: 0,
            route: None,
            list_at: None,
            chats_at: None,
            look_again: None,
            begins: jobs::Begins::default(),
            puts_key: Arc::default(),
            removes_key: Arc::default(),
            notes: Kept::default(),
            artifacts: Kept::default(),
            setups: Kept::default(),
            plugins: plugins::Followed::default(),
            plugin_turns: plugins::Turns::default(),
            logos: Logos::default(),
            served: Arc::default(),
            wishes: grants::Wishes::default(),
            screens,
            shells: shells::Rooms::default(),
            ports: ports::Rooms::default(),
            works: works::Works::default(),
            out: Vec::new(),
        }
    }

    /// What to do now, after each thing that happened.
    pub fn take_out(&mut self, now: Now) -> Vec<Out> {
        // The gate may have let go of a device while it dealt with another one: it hears nothing more.
        let gone: Vec<_> = self
            .devices
            .keys()
            .filter(|device| !self.gate.is_still_allowed(device))
            .cloned()
            .collect();
        for device in gone {
            if self.gate.devices().iter().any(|known| known.id == device) {
                // It may come back once this machine shares again.
                self.end_all(&device, Ending::SharingOff, now);
            } else {
                self.forget(&device, Ending::Removed, now);
            }
        }
        std::mem::take(&mut self.out)
    }

    // Connections

    /// `conn`: a number that no connection had before.
    pub fn open(&mut self, conn: u64, way: Way, now: Now) {
        let is_direct = matches!(way, Way::Direct { .. });
        let guest = match self.gate.guest(way) {
            Ok(guest) => guest,
            Err(why) => {
                self.greet(conn, &Greeting::Refused { why });
                return self.out.push(Out::End { conn });
            }
        };
        let new = Conn {
            is_direct,
            guest: guest.number(),
            since: now.steady,
            who: Who::Greets(Box::new(guest)),
            is_asked_about: false,
            n: 0,
            early: 0,
            watches: VecDeque::new(),
            looks: 0,
            projects: None,
            said: HashMap::new(),
            follows_notes: false,
            notes: None,
            follows_settings: false,
            settings: None,
            artifacts: HashMap::new(),
            setup: None,
            follows_plugins: None,
            plugins: None,
            pictures: plugins::Told::default(),
            sign_ins: Vec::new(),
            named: HashMap::new(),
            desk: Desk::default(),
            shells: None,
            grants: None,
        };
        self.conns.insert(conn, new);
    }

    /// `peer`: whose the line is now ([`aere_secure::DirectLine::peer`]).
    pub fn heard(&mut self, conn: u64, line: &[u8], peer: Option<&str>, now: Now) {
        let Some(one) = self.conns.get_mut(&conn) else {
            return;
        };
        match &mut one.who {
            Who::Greets(guest) => {
                one.early += 1;
                if one.early > MAX_EARLY_LINES {
                    return self.end(conn, now);
                }
                let Some(greeting) = aere_wire::read_from_stranger::<Greeting>(line) else {
                    return;
                };
                let step = self.gate.hear(guest, &greeting, peer, now);
                self.step(conn, step, now);
            }
            // It says nothing before it heard that it is in.
            Who::Enters(..) => self.end(conn, now),
            Who::In(device, kind) => {
                let (device, is_phone) = (device.clone(), *kind == DeviceKind::Phone);
                if !self.gate.is_still_allowed(&device) {
                    return self.put_out(conn, Ending::Removed, now);
                }
                if let Some(asked) = aere_wire::read::<Asked>(line) {
                    self.asked(conn, &device, is_phone, asked, now);
                }
            }
        }
    }

    fn step(&mut self, conn: u64, step: Step, now: Now) {
        match step {
            Step::Nothing => {}
            Step::Send(greeting) => self.greet(conn, &greeting),
            Step::Refuse(why) => {
                self.greet(conn, &Greeting::Refused { why });
                self.end(conn, now);
            }
            Step::Ask { gave_way } => {
                if gave_way {
                    self.out.push(Out::Next(Next::Leave(None)));
                }
                if let Some(asking) = self.gate.asking() {
                    let code = asking.code.clone();
                    self.greet(conn, &Greeting::Waiting { code });
                }
                if let Some(one) = self.conns.get_mut(&conn) {
                    one.is_asked_about = true;
                }
                self.out.push(Out::Asked { conn });
            }
            Step::Welcome { device, kind } => {
                let Some(one) = self.conns.get_mut(&conn) else {
                    return;
                };
                one.who = Who::Enters(device.clone(), kind);
                // The person may have taken their time with the answer.
                one.is_asked_about = false;
                one.since = now.steady;
                if one.is_direct {
                    self.out.push(Out::Welcome { conn, peer: device });
                } else {
                    self.is_now(conn, true, now);
                }
            }
        }
    }

    /// The answer to [`Out::Welcome`].
    pub fn is_now(&mut self, conn: u64, is: bool, now: Now) {
        let Some(one) = self.conns.get_mut(&conn) else {
            return;
        };
        let Who::Enters(device, kind) = &one.who else {
            return;
        };
        let (device, kind) = (device.clone(), *kind);
        if !is || !self.gate.is_still_allowed(&device) {
            return self.end(conn, now);
        }
        one.who = Who::In(device.clone(), kind);
        self.out.push(Out::Save);
        let all = self.conns_of(&device);
        if all.len() > MAX_OF_DEVICE {
            self.end(all[0], now);
        }
        self.is_back(&device);
        self.devices.entry(device).or_default();
        let app = self.machine.app.clone();
        self.greet(conn, &Greeting::Welcome { app });
        if kind == DeviceKind::Phone {
            let offer = AlertOffer {
                is_possible: false,
                key: None,
                way: Some(AlertOffer::WAY),
            };
            self.say(conn, Event::Alerts { offer });
            self.engine.look_at_sign_ins();
        }
        self.say_grants();
        match self.state {
            Follow::No => self.follow(),
            Follow::Coming(..) => {}
            Follow::Here => self.say_list_to(conn),
        }
        self.look_for_agents(now);
        self.ask_limits(now);
        self.say_agents();
        self.keep_up(now);
        self.say_artifacts();
    }

    /// Its use of this machine is over, or the whole connection.
    pub fn closed(&mut self, conn: u64, now: Now) {
        self.leave_shells(conn, now);
        self.leave_screens(conn, now);
        self.leave_ports(conn);
        self.leave_works(conn);
        self.follow_streams(now);
        let Some(one) = self.conns.remove(&conn) else {
            return;
        };
        self.gate.left(one.guest);
        if let Who::In(device, _) = &one.who {
            self.gate.last_heard(device, now.unix);
        }
        self.out.push(Out::Save);
        for coming in self.coming.values_mut() {
            coming.is_for.retain(|one| *one != conn);
        }
        self.keep_up(now);
        self.mark_unwatched(now);
    }

    fn end(&mut self, conn: u64, now: Now) {
        self.out.push(Out::End { conn });
        self.closed(conn, now);
    }

    fn put_out(&mut self, conn: u64, why: Ending, now: Now) {
        self.say(conn, Event::Ended { why });
        self.end(conn, now);
    }

    fn conn_of(&self, guest: u64) -> Option<u64> {
        let mut conns = self.conns.iter();
        conns.find(|(_, one)| one.guest == guest).map(|(id, _)| *id)
    }

    fn conns_of(&self, device: &str) -> Vec<u64> {
        let is = |one: &Conn| matches!(&one.who, Who::In(it, _) if it == device);
        let conns = self.conns.iter().filter(|(_, one)| is(one));
        conns.map(|(id, _)| *id).collect()
    }

    /// Those that are in, and whether each is a phone.
    fn all_in(&self) -> Vec<(u64, bool)> {
        let phone = |one: &Conn| match one.who {
            Who::In(_, kind) => Some(kind == DeviceKind::Phone),
            _ => None,
        };
        let conns = self.conns.iter();
        conns
            .filter_map(|(id, one)| Some((*id, phone(one)?)))
            .collect()
    }

    fn greet(&mut self, conn: u64, greeting: &Greeting) {
        let line = aere_wire::line(greeting);
        self.out.push(Out::Send { conn, line });
    }

    fn say(&mut self, conn: u64, event: Event) {
        let Some(one) = self.conns.get_mut(&conn) else {
            return;
        };
        one.n += 1;
        let (n, event) = (one.n, Some(event));
        let line = aere_wire::line(&Numbered { n, event });
        if line.len() > aere_wire::MAX_LINE_BYTES {
            one.n -= 1;
            return tracing::warn!(bytes = line.len(), "a line too long for a device");
        }
        self.out.push(Out::Send { conn, line });
    }

    fn say_new(&mut self, conn: u64, what: (Said, String, Option<Id>), event: Event) {
        let Some(one) = self.conns.get_mut(&conn) else {
            return;
        };
        if one.said.get(&what) != Some(&event) {
            one.said.insert(what, event.clone());
            self.say(conn, event);
        }
    }

    /// The devices that are in now.
    pub fn is_here(&self, device: &str) -> bool {
        let mut conns = self.conns.values();
        conns.any(|one| matches!(&one.who, Who::In(it, _) if it == device))
    }

    /// This machine is reached somewhere else now.
    pub fn moved(&mut self, route: Option<Route>, now: Now) {
        if self.route != route {
            self.route = route;
            self.list_at.get_or_insert(now.steady + LIST_PAUSE);
        }
    }

    // What the person here decides

    /// Allow or Don't Allow for the device that is asked about. `code`: the digits they saw. False: nobody with these asks any more,
    /// or a remote device acted within the last two seconds (taking away always works).
    pub fn answer(&mut self, allow: bool, code: &str, now: Now) -> bool {
        if allow && !self.is_person_here(now) {
            return false;
        }
        let Some((guest, step)) = self.gate.answer(allow, code, now) else {
            return false;
        };
        self.out.push(Out::Save);
        if let Step::Welcome { device, .. } = &step {
            self.is_let_in_anew(&device.clone(), now);
        }
        if let Some(conn) = self.conn_of(guest) {
            self.step(conn, step, now);
        }
        true
    }

    /// Whoever is asked about as this guest may come in by itself now.
    pub fn refuse(&mut self, guest: u64, why: Refusal, now: Now) {
        if let Some(conn) = self.conn_of(guest) {
            self.step(conn, Step::Refuse(why), now);
        }
    }

    pub fn remove(&mut self, device: &str, now: Now) {
        self.gate.remove(device);
        self.out.push(Out::Save);
        self.forget(device, Ending::Removed, now);
    }

    fn forget(&mut self, device: &str, why: Ending, now: Now) {
        self.drop_grants(device, true, now);
        self.end_all(device, why, now);
        self.devices.remove(device);
        self.plugin_turns.drop_waiting(Some(device));
        self.engine.forget_phone(device);
        let mut files = self.files.lock().unwrap_or_else(PoisonError::into_inner);
        files.forget(device);
    }

    fn end_all(&mut self, device: &str, why: Ending, now: Now) {
        if !self.conns_of(device).is_empty() {
            self.drop_grants(device, false, now);
        }
        for conn in self.conns_of(device) {
            self.put_out(conn, why, now);
        }
        let enters = |one: &Conn| matches!(&one.who, Who::Enters(it, _) if it == device);
        let entering = self.conns.iter().filter(|(_, one)| enters(one));
        for conn in entering.map(|(conn, _)| *conn).collect::<Vec<_>>() {
            self.end(conn, now);
        }
    }

    pub fn share(&mut self, is_on: bool, now: Now) {
        if is_on {
            self.gate.start_sharing();
        } else {
            let next = self.gate.stop_sharing();
            self.out.push(Out::Next(next));
            for device in self.devices.keys().cloned().collect::<Vec<_>>() {
                self.drop_grants(&device, false, now);
            }
            self.engine.shells().close_all_of(None);
            for conn in self.conns.keys().copied().collect::<Vec<_>>() {
                match self.conns[&conn].who {
                    Who::In(..) => self.put_out(conn, Ending::SharingOff, now),
                    _ => self.step(conn, Step::Refuse(Refusal::SharingOff), now),
                }
            }
            // What wasn't begun isn't done, and may be asked for again. What was stays known, so that it isn't done twice.
            for (id, device) in &mut self.devices {
                self.engine.forget_phone(id);
                for press in device.queue.drain(..) {
                    device.doing.remove(&press.id);
                    device.begins.remove(&press.id);
                }
            }
            for asked in self.plugin_turns.drop_waiting(None) {
                if let Some(device) = self.devices.get_mut(&asked.device) {
                    device.doing.remove(&asked.id);
                }
            }
            self.rest();
        }
        self.out.push(Out::Save);
    }

    pub fn quit(&mut self, now: Now) {
        for (conn, _) in self.all_in() {
            self.put_out(conn, Ending::Quitting, now);
        }
    }

    // Time

    pub fn deadline(&self) -> Option<Instant> {
        let greets = self.conns.values().filter(|one| one.may_be_late());
        let greets = greets.map(|one| one.since + GREETING_TIME);
        let files = self.files.lock().unwrap_or_else(PoisonError::into_inner);
        let streams = self.live.values().filter_map(|live| live.unwatched);
        let is_here = self.state == Follow::Here;
        let kept = [
            self.notes.deadline(),
            self.artifacts.deadline(),
            self.setups.deadline(),
        ];
        greets
            .chain(streams.map(|since| since + STREAM_LIFETIME))
            .chain(self.gate.deadline())
            .chain(files.deadline())
            .chain(self.list_at)
            .chain(self.chats_at)
            .chain(self.look_again)
            .chain(kept.into_iter().flatten().filter(|_| is_here))
            .chain(artifacts::lock(&self.served).deadline())
            .chain(self.wishes.deadline())
            .chain(self.screens.deadline())
            .chain(self.shells.deadline())
            .min()
    }

    pub fn tick(&mut self, now: Now) {
        let (refused, next) = self.gate.tick(now);
        if next != Next::Nothing {
            self.out.push(Out::Next(next));
        }
        if let Some((guest, why)) = refused {
            self.out.push(Out::Save);
            if let Some(conn) = self.conn_of(guest) {
                match self.conns[&conn].who {
                    Who::In(..) => self.put_out(conn, Ending::Removed, now),
                    _ => self.step(conn, Step::Refuse(why), now),
                }
            }
        }
        let is_late = |one: &Conn| one.may_be_late() && now.steady >= one.since + GREETING_TIME;
        let late: Vec<_> = self.conns.iter().filter(|(_, one)| is_late(one)).collect();
        for conn in late.into_iter().map(|(conn, _)| *conn).collect::<Vec<_>>() {
            self.end(conn, now);
        }
        self.files
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .drop_old(now);
        if self.chats_at.is_some_and(|at| now.steady >= at) {
            self.chats_at = None;
            self.say_chats(now);
        }
        if self.list_at.is_some_and(|at| now.steady >= at) {
            self.list_at = None;
            for (conn, _) in self.all_in() {
                self.say_list_to(conn);
            }
            // There may be other projects.
            self.keep_up(now);
            self.say_notes();
            self.say_artifacts();
            self.say_setups(now);
        }
        self.live.retain(|_, live| {
            live.unwatched
                .is_none_or(|since| now.steady < since + STREAM_LIFETIME)
        });
        artifacts::lock(&self.served).drop_old(now.steady);
        if self.look_again.is_some_and(|at| now.steady >= at) {
            if self.is_left() {
                self.let_go();
            } else {
                self.look_at_work();
            }
        }
        self.tick_wishes(now);
        self.tick_screens(now);
        self.tick_shells(now);
        self.keep_up(now);
        self.rest();
    }

    /// Nobody is here, and all they asked for is done.
    fn is_left(&self) -> bool {
        let is_done = self.devices.values().all(|one| one.doing.is_empty());
        is_done && self.all_in().is_empty()
    }

    /// Nobody is here, nobody who left may still ask for what they missed, and all they asked for is done: nothing is followed.
    fn rest(&mut self) {
        if self.state == Follow::Here && self.live.is_empty() && self.is_left() {
            self.let_go();
        }
    }

    fn let_go(&mut self) {
        self.state = Follow::No;
        self.work = Work::default();
        self.list_at = None;
        self.chats_at = None;
        self.look_again = None;
        self.live.clear();
        self.coming.clear();
        self.notes.let_go();
        self.artifacts.let_go();
        self.setups.let_go();
        self.plugins = plugins::Followed::default();
        self.logos.clear();
        for agent in self.agents.values_mut() {
            agent.sign_in = None;
        }
        self.out.push(Out::Follow(false));
    }

    // The engine

    fn follow(&mut self) {
        // First the changes, then what they change: none is missed in between.
        self.out.push(Out::Follow(true));
        self.look_at_work();
    }

    fn look_at_work(&mut self) {
        self.look_again = None;
        self.look += 1;
        let look = self.look;
        self.state = Follow::Coming(look, Vec::new());
        let engine = self.engine.clone();
        let job = async move {
            let work = async {
                let work = engine.look(Topic::Workspace).await?;
                // After it: a question that came or went in between is among the changes.
                Ok((work, engine.open_requests().await?))
            };
            Done::Work(look, work.await)
        };
        self.out.push(Out::Start(job.boxed()));
    }

    pub fn changed(&mut self, change: Change, now: Now) {
        match &change {
            Change::Settings => {
                self.say_notes();
                self.say_agents();
                self.say_settings();
                // (An agent may be off now, or on.)
                self.list_at.get_or_insert(now.steady + LIST_PAUSE);
                self.look_at_all_plugins(AgentRead::Lately);
                if self.conns.values().any(|one| one.setup.is_some()) {
                    self.setups.all_are_different(now.steady + LIST_PAUSE);
                    for agent in self.engine.plugin_agents() {
                        let engine = self.engine.clone();
                        // (It is told as an event when there is more to say.)
                        let glance = async move {
                            engine.agent(agent, AgentRead::Lately).await.ok();
                            Done::Glanced
                        };
                        self.out.push(Out::Start(glance.boxed()));
                    }
                }
            }
            Change::Agent(kind) => self.look_again_at(kind, Again::All),
            Change::SignIns => {
                self.say_sign_ins();
                self.list_at.get_or_insert(now.steady + LIST_PAUSE);
                if self.all_in().iter().any(|(_, is_phone)| *is_phone) {
                    self.engine.look_at_sign_ins();
                }
            }
            Change::Shell(id, change) => self.shell_changed(*id, *change, now),
            Change::Shells => self.shells_may_differ(now),
            Change::Work => self.work_changed(now),
            Change::Screen => self.follow_screens(now),
            Change::Missed => {
                self.look_at_shells(now);
                self.start_over(now);
            }
            Change::Event(envelope) => {
                match &mut self.state {
                    Follow::No => return,
                    Follow::Coming(_, waiting) => waiting.push(envelope.clone()),
                    Follow::Here => self.hear(envelope, now),
                }
                let Some(thread) = envelope.event.thread_id() else {
                    return;
                };
                if let Some(coming) = self.coming.get_mut(thread) {
                    coming.changes.push(change);
                } else if let Some(live) = self.live.get_mut(thread)
                    && live.chat.hear(envelope.seq, &envelope.event)
                {
                    self.is_different(thread, now);
                }
            }
            Change::Delta(delta) => {
                if let Some(coming) = self.coming.get_mut(&delta.thread_id) {
                    coming.changes.push(change);
                } else if let Some(live) = self.live.get_mut(&delta.thread_id)
                    && live.chat.grow(delta)
                {
                    self.is_different(&delta.thread_id, now);
                }
            }
        }
    }

    /// Some changes were lost.
    fn start_over(&mut self, now: Now) {
        if self.state == Follow::No {
            return;
        }
        self.look_at_work();
        self.notes.all_are_different(now.steady);
        self.artifacts.all_are_different(now.steady);
        self.setups.all_are_different(now.steady);
        self.look_at_all_plugins(AgentRead::No);
        artifacts::lock(&self.served).clear();
        self.say_artifact_changed(None);
        if self.conns.values().any(|one| one.follows_settings) {
            self.look_at_sign_ins();
        }
        let chats: HashSet<_> = self
            .live
            .keys()
            .chain(self.coming.keys())
            .cloned()
            .collect();
        for id in chats {
            self.look_at_chat(id);
        }
    }

    fn hear(&mut self, envelope: &loft_protocol::EventEnvelope, now: Now) {
        let thread = envelope.event.thread_id();
        let is_watched = thread.is_some_and(|thread| self.is_watched(thread));
        let soon = now.steady + LIST_PAUSE;
        match &envelope.event {
            EngineEvent::ProjectContextChanged { project_id }
            | EngineEvent::AllowedChanged { project_id, .. } => {
                self.setups.is_different(project_id, soon);
            }
            EngineEvent::ProjectUpdated { project } => {
                self.setups.is_different(&project.id, soon);
            }
            // (What a project's chats have of it stands in its settings.)
            EngineEvent::AgentHasChanged { agent } => {
                self.setups.all_are_different(soon);
                self.look_at_plugins(agent, AgentRead::No);
            }
            EngineEvent::MarketplacesChanged => {
                self.setups.all_are_different(soon);
                self.look_at_all_plugins(AgentRead::No);
            }
            EngineEvent::NotesChanged { project_id } => self.notes.is_different(project_id, soon),
            EngineEvent::ArtifactsChanged {
                project_id,
                artifact_id,
                ..
            } => {
                self.artifacts.is_different(project_id, soon);
                let artifact = wire_id(artifact_id.as_str());
                artifacts::lock(&self.served).forget(artifact.into());
                self.say_artifact_changed(Some(artifact));
            }
            EngineEvent::ModelsChanged { harness } => {
                // (Its account may be another one.)
                if harness.as_str() == HarnessId::OPENCODE {
                    self.asked_limits.remove(harness.as_str());
                }
                self.look_at_models(harness);
            }
            _ => {}
        }
        // (Said before they are forgotten.)
        let gone = match &envelope.event {
            EngineEvent::ThreadDeleted { thread_id } | EngineEvent::ThreadAside { thread_id } => {
                vec![thread_id.clone()]
            }
            EngineEvent::ProjectAside { project_id } => self.work.threads_of(project_id),
            _ => Vec::new(),
        };
        if !self.work.hear(envelope, &*self.engine, is_watched) {
            return;
        }
        self.list_at.get_or_insert(now.steady + LIST_PAUSE);
        // A question, or that somebody looked: it stands in the chat too.
        if let Some(thread) = thread {
            self.is_different(thread, now);
        }
        for thread in gone {
            self.live.remove(&thread);
            self.coming.remove(&thread);
            self.say_gone(&thread);
        }
        // What happened there meanwhile was said to nobody.
        if let EngineEvent::ThreadBack { .. } | EngineEvent::ProjectBack { .. } = &envelope.event {
            self.start_over(now);
        }
    }

    fn say_gone(&mut self, thread: &ThreadId) {
        let chat = wire_id(thread.as_str());
        for (conn, _) in self.all_in() {
            if self.unwatch(conn, chat) {
                self.say(conn, Event::Gone { chat });
            }
        }
    }

    /// Those who look at the chat hear it in a moment. Without anybody it is only noted.
    fn is_different(&mut self, thread: &ThreadId, now: Now) {
        if let Some(live) = self.live.get_mut(thread) {
            live.is_changed = true;
            if live.unwatched.is_none() {
                self.chats_at.get_or_insert(now.steady + CHAT_PAUSE);
            }
        }
    }

    /// What it changed in the engine has to be told first ([`Host::changed`]).
    pub fn done(&mut self, done: Done, now: Now) {
        match done {
            Done::Work(look, result) => self.take_work(look, result, now),
            Done::Chat(look, id, result) => self.take_chat(look, id, result, now),
            Done::Press {
                device,
                id,
                problem,
                fresh,
            } => {
                if let Some(one) = self.devices.get_mut(&device) {
                    // Another than that is Stop, which waits for nothing.
                    one.busy.take_if(|busy| *busy == id);
                }
                let is_begun = !matches!(fresh, Some(Fresh::NotBegun));
                self.take_fresh(fresh, now);
                match is_begun {
                    true => self.finish(&device, &id, problem, now),
                    false => self.was_not_begun(&device, &id, problem),
                }
                self.plugin_turns.is_done(&device, &id);
                self.next_plugin_changes();
                self.next_press(&device, now);
                self.rest();
            }
            Done::Look { conn, event } => {
                // A key that came or went is there before the answer is.
                if matches!(event, Event::KeyChanged { .. }) {
                    self.say_settings();
                }
                if let Some(one) = self.conns.get_mut(&conn) {
                    one.looks = one.looks.saturating_sub(1);
                    // From here on it hears what is different.
                    if let Event::ProjectSettings { id, settings } = &event
                        && let Some(open) = one.setup.as_mut().filter(|open| open.ask == *id)
                    {
                        open.said = settings.clone();
                    }
                    if let Event::ProjectSettings {
                        settings: Some(settings),
                        ..
                    } = &event
                    {
                        one.pictures.sees(plugins::pictures(settings), now.steady);
                    }
                    self.say(conn, event);
                    self.get_pictures(conn);
                    self.say_setups(now);
                }
            }
            Done::Status(kind, status) => {
                self.looking_for = self.looking_for.saturating_sub(1);
                self.take_status(kind, status);
                self.ask_limits(now);
                self.list_at.get_or_insert(now.steady);
                self.say_settings();
                self.next_presses(now);
            }
            Done::Again {
                agent: kind,
                what,
                status,
                sign_in,
            } => {
                match self.looks_again.remove(kind.as_str()).flatten() {
                    // It changed meanwhile: that was too early.
                    Some(Again::All) => return self.look_again_at(&kind, Again::All),
                    // (The page was only opened once more. This is the answer to that too.)
                    Some(Again::SignIn) if sign_in.is_none() => {
                        self.look_again_at(&kind, Again::SignIn);
                    }
                    _ => {}
                }
                if let Some(agent) = self.agents.get_mut(kind.as_str()) {
                    agent.sign_in = sign_in.flatten();
                }
                if what == Again::All {
                    self.asked_limits.remove(kind.as_str());
                    self.take_status(kind, status);
                    self.ask_limits(now);
                    self.list_at.get_or_insert(now.steady);
                    self.next_presses(now);
                }
                self.say_settings();
            }
            Done::Offers(kind, asked, offers, commands) => {
                let Offers {
                    models,
                    modes,
                    chats,
                } = offers;
                if let Some(agent) = self.agents.get_mut(kind.as_str()) {
                    if commands.is_some() {
                        agent.is_coming = false;
                    }
                    let is_newer = asked > agent.answered;
                    // One that couldn't say it now said it before.
                    if is_newer && !models.is_empty() {
                        agent.answered = asked;
                        agent.models = models;
                        agent.pays = chats;
                    }
                    if is_newer && !modes.is_empty() {
                        agent.modes = modes;
                    }
                    if let Some(commands) = commands.filter(|commands| !commands.is_empty()) {
                        agent.commands = commands;
                    }
                }
                self.say_agents();
                self.say_settings();
                self.say_setups(now);
                // What a project's threads begin with.
                self.list_at.get_or_insert(now.steady + LIST_PAUSE);
            }
            Done::Limits(kind, info) => {
                if let Some(agent) = self.agents.get_mut(kind.as_str()) {
                    agent.limits_are_coming = false;
                    // One that couldn't say it now may have said it before.
                    if let Some(info) = info {
                        agent.limits = Some(agents::limits(&kind, &info));
                        agent.needs_account = agents::needs_account(&info);
                        agent.days = agents::days(&info);
                    } else if kind.as_str() == HarnessId::OPENCODE {
                        // (What it said before comes as an answer while it holds.)
                        agent.limits = agent.limits.take().map(|_| (None, Vec::new()));
                        agent.needs_account = false;
                    }
                }
                self.say_agents();
            }
            Done::Notes(look, found) => {
                if self.notes.take(look, found, now.steady) {
                    self.say_notes();
                }
                self.keep_up(now);
            }
            Done::Plugins(agent, has) => {
                let again = self.plugins.came(agent.as_str(), has);
                self.say_plugins(&agent, now);
                if let Some(read) = again {
                    self.look_at_plugins(&agent, read);
                }
            }
            Done::Shell(opened) => self.shell_opened(opened, now),
            Done::Typed(id, at, count) => self.has_typed(id, at, count, now),
            Done::ScreenPicture(at, turn, picture) => self.screen_picture(at, turn, picture, now),
            Done::ScreenEnded(at, turn, is_stopped) => self.screen_ended(at, turn, is_stopped, now),
            Done::ScreenCopied(at, turn, control_gen, text) => {
                self.screen_copied(at, turn, control_gen, text, now)
            }
            Done::WorkBegun(at, begun) => self.work_begun(at, begun, now),
            Done::WorkMoved(at, moved) => self.work_moved(at, moved, now),
            Done::Glanced => {}
            Done::Picture(conn, (key, picture)) => {
                let Some(one) = self.conns.get_mut(&conn) else {
                    return;
                };
                one.pictures.came(&key, picture.is_some(), now.steady);
                if let Some(SmallPicture { png, is_whole }) = picture {
                    self.say(conn, Event::KitPicture { key, png, is_whole });
                }
                self.get_pictures(conn);
            }
            Done::Setups(look, found) => {
                if self.setups.take(look, found, now.steady) {
                    self.say_setups(now);
                }
                self.keep_up(now);
            }
            Done::Artifacts(look, found) => {
                if self.artifacts.take(look, found, now.steady) {
                    self.say_artifacts();
                }
                self.keep_up(now);
            }
        }
    }

    fn take_work(
        &mut self,
        look: u64,
        result: Result<(Snapshot, Vec<RuntimeRequest>), ErrorBody>,
        now: Now,
    ) {
        let waiting = match &mut self.state {
            Follow::Coming(last, waiting) if *last == look => std::mem::take(waiting),
            _ => return,
        };
        let (snapshot, open) = match result {
            Ok(work) => work,
            Err(error) => {
                // An empty list would say that all chats are gone. The next look knows what changed until then.
                tracing::warn!(code = ?error.code, "the engine didn't say its chats");
                self.look_again = Some(now.steady + AGAIN_PAUSE);
                return;
            }
        };
        self.state = Follow::Here;
        self.work.load(snapshot, open, &*self.engine);
        for envelope in waiting {
            self.hear(&envelope, now);
        }
        // Watched before this machine's chats were known here.
        for (conn, _) in self.all_in() {
            let watched = self
                .conns
                .get_mut(&conn)
                .map(|one| std::mem::take(&mut one.watches));
            for watch in watched.into_iter().flatten() {
                self.watch(conn, watch, now);
            }
        }
        self.next_presses(now);
        self.list_at = Some(now.steady);
        self.keep_up(now);
    }

    fn look_at_chat(&mut self, id: ThreadId) {
        self.look += 1;
        let look = self.look;
        self.coming.entry(id.clone()).or_default().look = look;
        let engine = self.engine.clone();
        let job = async move {
            let snapshot = engine.look(Topic::Thread(id.clone())).await;
            Done::Chat(look, id, snapshot)
        };
        self.out.push(Out::Start(job.boxed()));
    }

    fn take_chat(
        &mut self,
        look: u64,
        id: ThreadId,
        result: Result<Snapshot, ErrorBody>,
        now: Now,
    ) {
        if self
            .coming
            .get(&id)
            .is_none_or(|coming| coming.look != look)
        {
            return;
        }
        let Some(coming) = self.coming.remove(&id) else {
            return;
        };
        let Some((mut chat, open)) = result.ok().and_then(LiveChat::new) else {
            return self.say_gone(&id);
        };
        self.work.asks.set(&id, &open);
        for change in &coming.changes {
            match change {
                Change::Event(envelope) => {
                    // From before the snapshot, as after changes were lost. It knows better.
                    if chat.has(envelope.seq) {
                        continue;
                    }
                    chat.hear(envelope.seq, &envelope.event);
                    if let EngineEvent::RequestOpened { request }
                    | EngineEvent::RequestUpdated { request } = &envelope.event
                    {
                        self.work.asks.put(request);
                    }
                }
                Change::Delta(delta) => {
                    chat.grow(delta);
                }
                Change::Settings
                | Change::SignIns
                | Change::Agent(_)
                | Change::Shell(..)
                | Change::Shells
                | Change::Work
                | Change::Screen
                | Change::Missed => {}
            }
        }
        self.list_at.get_or_insert(now.steady + LIST_PAUSE);
        if let Some(live) = self.live.get_mut(&id) {
            live.chat = chat;
            self.is_different(&id, now);
        } else if coming.is_for.is_empty() {
            // Whoever wanted it left.
            return;
        } else {
            let wire = wire(&self.work, &mut chat, &self.machine.home, now);
            let live = Live {
                chat,
                stream: Stream::new(wire),
                is_changed: false,
                unwatched: None,
            };
            self.live.insert(id.clone(), live);
        }
        for conn in coming.is_for {
            self.show(conn, &id);
        }
    }

    // Chats

    fn is_watched(&self, thread: &ThreadId) -> bool {
        let mut watches = self.conns.values().flat_map(|one| &one.watches);
        watches.any(|watch| watch.thread == *thread)
    }

    fn watch(&mut self, conn: u64, watch: Watch, now: Now) {
        let (chat, thread) = (watch.chat, watch.thread.clone());
        self.unwatch(conn, chat);
        let is_there = self.work.threads.contains_key(&thread);
        if self.state == Follow::Here && !is_there && !self.is_to_begin(conn, chat) {
            return self.say(conn, Event::Gone { chat });
        }
        // While nobody looked, and what the others hear in a moment.
        self.say_chat(&thread, now);
        let watches = self.conns.get(&conn).map(|one| &one.watches);
        let oldest = watches.filter(|all| all.len() >= MAX_WATCHED);
        if let Some(oldest) = oldest.and_then(|all| all.front()).map(|watch| watch.chat) {
            self.unwatch(conn, oldest);
            self.mark_unwatched(now);
        }
        let Some(one) = self.conns.get_mut(&conn) else {
            return;
        };
        one.watches.push_back(watch);
        if self.state != Follow::Here || !is_there {
            return;
        }
        if let Some(live) = self.live.get_mut(&thread) {
            live.unwatched = None;
            self.show(conn, &thread);
        } else {
            if !self.coming.contains_key(&thread) {
                self.look_at_chat(thread.clone());
            }
            if let Some(coming) = self.coming.get_mut(&thread) {
                coming.is_for.push(conn);
            }
        }
    }

    /// A device made its key and may open it before it is there.
    fn is_to_begin(&self, conn: u64, chat: Id) -> bool {
        let Some(Who::In(device, _)) = self.conns.get(&conn).map(|one| &one.who) else {
            return false;
        };
        let mut begins = self.devices.get(device).into_iter();
        begins.any(|one| one.begins.values().any(|it| *it == chat))
    }

    /// It is there now, or it never will be.
    fn has_begun(&mut self, device: &str, chat: Id, now: Now) {
        for conn in self.conns_of(device) {
            let watches = self.conns.get_mut(&conn).map(|one| &mut one.watches);
            let watch = watches.and_then(|all| {
                let at = all.iter().position(|watch| watch.chat == chat)?;
                all.remove(at)
            });
            if let Some(watch) = watch {
                self.watch(conn, watch, now);
            }
        }
    }

    /// What this device doesn't have yet, or all of it.
    fn show(&mut self, conn: u64, thread: &ThreadId) {
        let Some(live) = self.live.get(thread) else {
            return;
        };
        let one = self.conns.get_mut(&conn);
        let mut watches = one.into_iter().flat_map(|one| &mut one.watches);
        let Some(watch) = watches.find(|watch| watch.thread == *thread) else {
            return;
        };
        // What changed since the last time comes to everybody who watches, a moment later.
        let missed = watch.have.take().and_then(|have| live.stream.missed(&have));
        match (missed, watch.most) {
            (Some(missed), _) => {
                for change in missed {
                    self.say(
                        conn,
                        Event::Changed {
                            change: change.into(),
                        },
                    );
                }
            }
            (None, most) => {
                let chat = live.stream.chat();
                let chat = most.map_or_else(|| chat.clone(), |most| chat.ending(most));
                self.say(conn, Event::Chat { chat: chat.into() });
            }
        }
        self.say_around(conn, thread);
    }

    /// Returns whether it watched it.
    fn unwatch(&mut self, conn: u64, chat: Id) -> bool {
        let Some(one) = self.conns.get_mut(&conn) else {
            return false;
        };
        let count = one.watches.len();
        one.watches.retain(|watch| watch.chat != chat);
        one.said.retain(|(_, _, of), _| *of != Some(chat));
        one.named.remove(&chat);
        let is_gone = count != one.watches.len();
        if let Some(coming) = self.coming.get_mut(&ThreadId(engine_id(chat))) {
            coming.is_for.retain(|it| *it != conn);
        }
        is_gone
    }

    fn mark_unwatched(&mut self, now: Now) {
        let mut watched = HashSet::new();
        for watch in self.conns.values().flat_map(|one| &one.watches) {
            watched.insert(watch.thread.clone());
        }
        for (id, live) in &mut self.live {
            if watched.contains(id) {
                live.unwatched = None;
            } else {
                live.unwatched.get_or_insert(now.steady);
            }
        }
        self.rest();
    }

    fn say_chats(&mut self, now: Now) {
        let changed = |live: &Live| live.is_changed && live.unwatched.is_none();
        let chats = self.live.iter().filter(|(_, live)| changed(live));
        for thread in chats.map(|(id, _)| id.clone()).collect::<Vec<_>>() {
            self.say_chat(&thread, now);
        }
    }

    /// What changed in it, to all who look at it.
    fn say_chat(&mut self, thread: &ThreadId, now: Now) {
        let Some(live) = self.live.get_mut(thread) else {
            return;
        };
        live.is_changed = false;
        // Also when nothing did: how long the turn runs already is for whoever opens it now.
        let change =
            live.stream
                .update_fitted(wire(&self.work, &mut live.chat, &self.machine.home, now));
        for (conn, _) in self.all_in() {
            let mut watches = self.conns[&conn].watches.iter();
            if !watches.any(|it| it.thread == *thread) {
                continue;
            }
            if let Some(change) = &change {
                let change = Box::new(change.clone());
                self.say(conn, Event::Changed { change });
            }
            self.say_around(conn, thread);
        }
    }

    /// What a phone shows around a chat: what can be picked, the agent's commands, how full it is.
    fn say_around(&mut self, conn: u64, thread: &ThreadId) {
        let Some(live) = self.live.get(thread) else {
            return;
        };
        let is_phone = |one: &Conn| matches!(one.who, Who::In(_, DeviceKind::Phone));
        if !self.conns.get(&conn).is_some_and(is_phone) {
            return;
        }
        let thread = &live.chat.thread;
        let (kind, chat) = (&thread.harness, wire_id(thread.id.as_str()));
        let Some(agent) = self.agents.get(kind.as_str()) else {
            return;
        };
        let usual = self.engine.usual(kind);
        let options = agent.wire_options(kind, Some((thread, chat)), &usual);
        let commands = agent.wire_commands(kind, Some((thread, chat)));
        let (full, used) = (live.chat.full(), live.chat.used());
        // Another agent that says nothing takes back what the one before said.
        let was_said = self.conns.get(&conn).is_some_and(|one| {
            let mut said = one.said.keys();
            said.any(|(what, _, of)| *what == Said::Usage && *of == Some(chat))
        });
        let has_use = full.is_some() || !used.is_empty() || was_said;
        let usage = has_use.then(|| agent.wire_use(kind, chat, full, used));
        let of = |said| (said, kind.to_string(), Some(chat));
        let (of_options, of_commands, of_usage) =
            (of(Said::Options), of(Said::Commands), of(Said::Usage));
        self.say_new(conn, of_options, Event::Options { options });
        self.say_new(conn, of_commands, Event::Commands { commands });
        if let Some(usage) = usage {
            self.say_new(conn, of_usage, Event::Usage { usage });
        }
    }

    // The list

    fn say_list_to(&mut self, conn: u64) {
        if self.state != Follow::Here {
            return;
        }
        let Some(one) = self.conns.get(&conn) else {
            return;
        };
        let Who::In(_, kind) = &one.who else {
            return;
        };
        let is_phone = *kind == DeviceKind::Phone;
        let (projects, chats) = self.work.list(&self.agents);
        let agent = |(kind, agent): (&String, &Agent)| {
            agent.is_installed.then(|| aere_wire::Agent {
                kind: kind.clone(),
                name: agent_name(kind),
                is_signed_out: agent.is_signed_out.then_some(true),
            })
        };
        let yes = Some(true);
        let mut all = Projects {
            projects,
            opens_ports: (!is_phone).then_some(true),
            addresses: self
                .route
                .as_ref()
                .filter(|_| is_phone)
                .map(|route| route.addresses.clone()),
            agents: Some(self.agents.iter().filter_map(agent).collect()),
            looks_for_agents: (self.looking_for > 0).then_some(true),
            about: one.is_direct.then(|| About {
                kind: self.machine.kind.clone(),
                route: self.route.clone(),
            }),
            chats: Some(chats),
            takes_picks: yes,
            takes_edits: yes,
            takes_files: yes,
            starts_threads: yes,
            makes_projects: yes,
            says_usage: yes,
            keeps_notes: yes,
            shows_artifacts: yes,
            lists_artifacts: yes,
            changes_designs: yes.filter(|_| is_phone),
            changes_projects: yes.filter(|_| is_phone),
            switches_agents: yes.filter(|_| is_phone),
            switches_project_agents: yes.filter(|_| is_phone),
            makes_folders: yes.filter(|_| is_phone),
            takes_free_modes: yes.filter(|_| is_phone),
            takes_settings: yes.filter(|_| is_phone),
            sets_up_projects: yes.filter(|_| is_phone),
            archived: is_phone.then(|| self.work.archived()),
            sign_ins: is_phone.then(|| self.engine.sign_ins()),
            plugin_agents: is_phone.then(|| {
                let agents = self.engine.plugin_agents().into_iter();
                let agent = |kind: HarnessId| aere_wire::Agent {
                    name: agent_name(kind.as_str()),
                    kind: kind.0,
                    is_signed_out: None,
                };
                agents.map(agent).collect()
            }),
            ..Projects::default()
        };
        if one.projects.as_ref() == Some(&all) {
            return;
        }
        let known: Option<Vec<Row>> = one.projects.as_ref().and_then(|it| it.chats.clone());
        let had = one.projects.clone().filter(|_| is_phone);
        let whole = all.clone();
        if is_phone {
            all.leave_out_chats(known.as_deref());
            all.leave_out_icons(had.as_ref());
            all.leave_out_archived(had.as_ref());
        }
        if let Some(one) = self.conns.get_mut(&conn) {
            one.projects = Some(whole);
        }
        let projects = Box::new(all);
        self.say(conn, Event::Projects { projects });
        self.say_sign_ins();
    }

    /// To phones that know the list: how far what they began is, where it is another step than they heard last.
    fn say_sign_ins(&mut self) {
        let mut new = Vec::new();
        for (conn, one) in &mut self.conns {
            let Who::In(device, DeviceKind::Phone) = &one.who else {
                continue;
            };
            if one.projects.is_none() {
                continue;
            }
            let now = self.engine.signing_in(device);
            let is_new = |it: &&SignIn| !one.sign_ins.contains(it);
            new.extend(now.iter().filter(is_new).map(|it| (*conn, it.clone())));
            one.sign_ins = now;
        }
        for (conn, sign_in) in new {
            self.say(conn, Event::SignIn { sign_in });
        }
    }

    // What the engine keeps for each project

    /// Asks for what somebody looks at and isn't known, or is different by now.
    fn keep_up(&mut self, now: Now) {
        if self.state != Follow::Here {
            return;
        }
        let projects = || self.work.projects.iter().map(|project| &project.id);
        if self.conns.values().any(|one| one.follows_notes) {
            self.notes.follow(projects(), now.steady);
        } else {
            self.notes.let_go();
        }
        if self.all_in().iter().any(|(_, is_phone)| *is_phone) {
            self.artifacts.follow(projects(), now.steady);
        } else {
            self.artifacts.let_go();
            artifacts::lock(&self.served).clear();
        }
        let open = self.conns.values().filter_map(|one| one.setup.as_ref());
        let open = open.map(|open| &open.project);
        let open: Vec<_> = open
            .filter(|project| self.work.project(project.as_str()).is_some())
            .collect();
        if open.is_empty() {
            self.setups.let_go();
        } else {
            self.setups.follow(open.into_iter(), now.steady);
        }
        if let Some((look, projects)) = self.setups.due(now.steady) {
            let (engine, home) = (self.engine.clone(), self.machine.home.clone());
            let logos = self.logos.clone();
            let found = look_up(projects, move |project| {
                let (engine, home, logos) = (engine.clone(), home.clone(), logos.clone());
                async move { Ok(vec![setup::of(&*engine, project, &home, &logos).await?]) }
            });
            let job = found.map(move |found| Done::Setups(look, found));
            self.out.push(Out::Start(job.boxed()));
        }
        if let Some((look, projects)) = self.notes.due(now.steady) {
            let engine = self.engine.clone();
            let found = look_up(projects, move |project| {
                let engine = engine.clone();
                async move { notes::list(&*engine, project).await }
            });
            let job = found.map(move |found| Done::Notes(look, found));
            self.out.push(Out::Start(job.boxed()));
        }
        if let Some((look, projects)) = self.artifacts.due(now.steady) {
            let engine = self.engine.clone();
            let found = look_up(projects, move |project| {
                let engine = engine.clone();
                async move { artifacts::list(&*engine, project).await }
            });
            let job = found.map(move |found| Done::Artifacts(look, found));
            self.out.push(Out::Start(job.boxed()));
        }
    }

    fn take_fresh(&mut self, fresh: Option<Fresh>, now: Now) {
        match fresh {
            Some(Fresh::Notes(project, list)) => self.notes.put(project, list, now.steady),
            Some(Fresh::Artifacts(project, list)) => self.artifacts.put(project, list, now.steady),
            Some(Fresh::Setup(project, settings)) => {
                self.setups.put(project, vec![settings], now.steady);
                self.say_setups(now);
            }
            Some(Fresh::Plugins(agent, plugins)) => {
                self.plugins.put(agent.as_str(), plugins);
                self.say_plugins(&agent, now);
            }
            Some(Fresh::Settings) => {
                self.say_agents();
                self.say_settings();
            }
            Some(Fresh::NotBegun) | None => {}
        }
        self.say_notes();
        self.say_artifacts();
    }

    /// To those who follow them, if they are others than they heard last.
    fn say_notes(&mut self) {
        let follows = |(id, one): (&u64, &Conn)| one.follows_notes.then_some(*id);
        let conns: Vec<_> = self.conns.iter().filter_map(follows).collect();
        if conns.is_empty() || self.state != Follow::Here || !self.notes.is_known() {
            return;
        }
        let mut room = MAX_NOTES_BYTES;
        // One whose notes couldn't be read is left out: an empty one would say that there are none.
        let mut of = |project: &ProjectId| {
            let mut notes = self.notes.of(project)?.to_vec();
            notes.retain(|note| {
                let bytes = note.name.len() + note.line.len() + note.by.len() + note.file.len();
                let left = room.checked_sub(bytes + 200);
                room = left.unwrap_or(0);
                left.is_some()
            });
            Some(NoteGroup {
                id: self.work.place(project),
                name: None,
                notes,
            })
        };
        let chats = match self.work.chats() {
            Some(project) => of(project),
            None => Some(NoteGroup {
                id: Id::NO_PROJECT,
                name: None,
                notes: Vec::new(),
            }),
        };
        let shown = self.work.shown_projects();
        let notes = Notes {
            is_on: self.engine.remembers(),
            groups: chats.into_iter().collect(),
            projects: Some(shown.filter_map(|project| of(&project.id)).collect()),
        };
        for conn in conns {
            let Some(one) = self.conns.get_mut(&conn) else {
                continue;
            };
            if one.notes.as_ref() != Some(&notes) {
                one.notes = Some(notes.clone());
                let notes = notes.clone();
                self.say(conn, Event::Notes { notes });
            }
        }
    }

    /// To the phones that have that page open, if it is another than they heard last.
    fn say_settings(&mut self) {
        let follows = |(id, one): (&u64, &Conn)| one.follows_settings.then_some(*id);
        let conns: Vec<_> = self.conns.iter().filter_map(follows).collect();
        if conns.is_empty() {
            return;
        }
        let now = settings::now(&*self.engine, &self.agents);
        for conn in conns {
            let Some(one) = self.conns.get_mut(&conn) else {
                continue;
            };
            if one.settings.as_ref() != Some(&now) {
                one.settings = Some(now.clone());
                let settings = now.clone();
                self.say(conn, Event::Settings { settings });
            }
        }
    }

    /// To the phones that have a project's settings open, once they heard how they were.
    fn say_setups(&mut self, now: Now) {
        if self.state != Follow::Here {
            return;
        }
        let mut new = Vec::new();
        for (conn, one) in &self.conns {
            let Some(open) = &one.setup else { continue };
            let there = self.setups.of(&open.project).and_then(|list| list.first());
            let project = self.work.project(open.project.as_str());
            if let (Some(said), Some(there), Some(project)) = (&open.said, there, project) {
                let now = ProjectSettings {
                    models: self.models_of(project),
                    ..there.clone()
                };
                if *said != now {
                    new.push((*conn, self.work.place(&project.id), now));
                }
            }
        }
        for (conn, project, settings) in new {
            let open = self.conns.get_mut(&conn).and_then(|one| one.setup.as_mut());
            if let Some(open) = open {
                open.said = Some(settings.clone());
            }
            if let Some(one) = self.conns.get_mut(&conn) {
                one.pictures.sees(plugins::pictures(&settings), now.steady);
            }
            self.say(conn, Event::ProjectSetup { project, settings });
            self.get_pictures(conn);
        }
    }

    // What the agents have for all of their chats

    fn followed_plugins(&self) -> HashSet<String> {
        let open = self
            .conns
            .values()
            .filter_map(|one| one.follows_plugins.as_ref());
        open.map(|agent| agent.0.clone()).collect()
    }

    fn look_at_plugins(&mut self, agent: &HarnessId, read: AgentRead) {
        let followed = self.followed_plugins();
        self.plugins.only(&followed);
        if !followed.contains(agent.as_str()) || !self.plugins.look(agent.as_str(), read) {
            return;
        }
        let (engine, logos, agent) = (self.engine.clone(), self.logos.clone(), agent.clone());
        let job = async move {
            let has = engine.agent(agent.clone(), read).await.ok();
            Done::Plugins(agent, has.map(|has| plugins::rows(&has, &logos)))
        };
        self.out.push(Out::Start(job.boxed()));
    }

    fn look_at_all_plugins(&mut self, read: AgentRead) {
        for agent in self.followed_plugins() {
            self.look_at_plugins(&HarnessId(agent), read);
        }
    }

    /// To the phones that have that agent's page open, if it is another than they heard last.
    fn say_plugins(&mut self, agent: &HarnessId, now: Now) {
        let Some(there) = self.plugins.of(agent.as_str()) else {
            return;
        };
        let mut new = Vec::new();
        for (conn, one) in &mut self.conns {
            if one.follows_plugins.as_ref() == Some(agent) && one.plugins.as_ref() != Some(there) {
                one.plugins = Some(there.clone());
                let pictures = there.items.iter().map(|item| &item.picture);
                one.pictures.sees(pictures, now.steady);
                new.push(*conn);
            }
        }
        let there = there.clone();
        for conn in new {
            let plugins = there.clone();
            self.say(conn, Event::Plugins { plugins });
            self.get_pictures(conn);
        }
    }

    /// Each once for a phone, as soon as it is here.
    fn get_pictures(&mut self, conn: u64) {
        let Some(one) = self.conns.get_mut(&conn) else {
            return;
        };
        for key in one.pictures.next() {
            let logo = self.logos.get(&key);
            let engine = self.engine.clone();
            let job = async move {
                let picture = match logo {
                    Some(logo) => engine.small_picture(logo.project, logo.at).await,
                    None => None,
                };
                Done::Picture(conn, (key, picture))
            };
            self.out.push(Out::Start(job.boxed()));
        }
    }

    /// To phones: what there is in each project.
    fn say_artifacts(&mut self) {
        if self.state != Follow::Here {
            return;
        }
        let of = |project: &ProjectId| {
            let list = self.artifacts.of(project)?;
            Some((self.work.place(project), list.clone()))
        };
        let mut all: Vec<_> = self
            .work
            .projects
            .iter()
            .filter_map(|project| of(&project.id))
            .collect();
        if self.work.chats().is_none() {
            all.push((Id::NO_PROJECT, Arc::default()));
        }
        for (conn, _) in self.all_in().into_iter().filter(|(_, is_phone)| *is_phone) {
            for (project, list) in &all {
                let Some(one) = self.conns.get_mut(&conn) else {
                    break;
                };
                if one.artifacts.get(project) != Some(list) {
                    one.artifacts.insert(*project, list.clone());
                    let (project, items) = (*project, list.to_vec());
                    self.say(conn, Event::Artifacts { project, items });
                }
            }
        }
    }

    /// `None`: any of them may have.
    fn say_artifact_changed(&mut self, artifact: Option<Id>) {
        for (conn, _) in self.all_in() {
            let named = self.conns[&conn].named.values().flatten();
            let mut named: Vec<_> = named
                .filter(|one| artifact.is_none_or(|artifact| artifact == **one))
                .copied()
                .collect();
            named.sort_unstable();
            named.dedup();
            for artifact in named {
                self.say(conn, Event::ArtifactChanged { artifact });
            }
        }
    }

    /// `chat`: one that this phone looks at and that names it, or the project that lists it.
    fn show_artifact(&mut self, conn: u64, id: String, chat: Id, ask: ArtifactAsk, now: Now) {
        let answer = |state| Event::Artifact {
            id: id.clone(),
            artifact: Artifact::new(state),
        };
        let busy = answer(ArtifactState::Later);
        if self.state != Follow::Here {
            return self.say(conn, busy);
        }
        let of = if self.watches(conn, chat) {
            let Some(live) = self.live.get(&ThreadId(engine_id(chat))) else {
                return self.say(conn, busy);
            };
            let Some(one) = self.conns.get_mut(&conn) else {
                return;
            };
            let named = one.named.entry(chat).or_default();
            if !named.contains(&ask.artifact) {
                if !names(live.stream.chat(), ask.artifact) {
                    return self.say(conn, answer(ArtifactState::Missing));
                }
                named.insert(ask.artifact);
            }
            None
        } else {
            match self.owner(chat) {
                Some(project) => Some(project),
                // A chat that isn't opened yet.
                None if self.is_chat(chat) => return self.say(conn, busy),
                None => return self.say(conn, answer(ArtifactState::Missing)),
            }
        };
        let is_listed = |project: &ProjectId| {
            let mut list = self.artifacts.of(project).into_iter().flat_map(|it| &**it);
            list.any(|item| item.id == ask.artifact)
        };
        let of = of.filter(|project| !is_listed(project));
        let (engine, served) = (self.engine.clone(), self.served.clone());
        let look = artifacts::answer(engine, served, ask, of, now.steady);
        let job = look.map(|artifact| Event::Artifact { id, artifact });
        self.look(conn, busy, job.boxed());
    }

    fn is_chat(&self, chat: Id) -> bool {
        self.work.threads.contains_key(&ThreadId(engine_id(chat)))
    }

    /// The engine's project that a device means: one it was told about, or the one of the chats outside projects.
    fn owner(&self, id: Id) -> Option<ProjectId> {
        if id == Id::NO_PROJECT {
            return self.work.chats().cloned();
        }
        self.work
            .project(&engine_id(id))
            .map(|project| project.id.clone())
    }

    fn change_note(&self, change: NoteChange) -> Begun {
        let engine = self.engine.clone();
        let owner = match &change {
            NoteChange::Save { owner, .. }
            | NoteChange::Delete { owner, .. }
            | NoteChange::PutBack { owner, .. } => *owner,
            NoteChange::Remember { on } => {
                let on = *on;
                return Begun::job(async move {
                    let done = engine.set_remembers(on).await;
                    done.err().map(|_| jobs::CANT_DO.to_owned())
                });
            }
        };
        let known = self.owner(owner);
        if known.is_none() && owner != Id::NO_PROJECT {
            return match change {
                NoteChange::Delete { .. } => Begun::Done(None),
                NoteChange::PutBack { .. } => Begun::no(notes::GONE),
                _ => Begun::no(notes::NOT_OPEN),
            };
        }
        let job = async move {
            let project = match known {
                Some(project) => project,
                // No chat was begun outside projects yet.
                None => match engine.chats().await {
                    Ok(project) => project,
                    Err(_) => return (Some(jobs::CANT_DO.to_owned()), None),
                },
            };
            let problem = notes::change(&*engine, &project, change).await;
            if problem.is_none()
                && let Ok(list) = notes::list(&*engine, project.clone()).await
            {
                return (None, Some(Fresh::Notes(project, list)));
            }
            (problem, None)
        };
        Begun::Job(job.boxed())
    }

    fn change_artifact(&self, project: Id, artifact: Id, edit: ArtifactEdit) -> Begun {
        let Some(project) = self.owner(project) else {
            return Begun::no(NO_PROJECT);
        };
        let engine = self.engine.clone();
        let job = async move {
            let problem = artifacts::edit(&*engine, &project, artifact, edit).await;
            if problem.is_none()
                && let Ok(list) = artifacts::list(&*engine, project.clone()).await
            {
                return (None, Some(Fresh::Artifacts(project, list)));
            }
            (problem, None)
        };
        Begun::Job(job.boxed())
    }

    // Agents

    fn look_for_agents(&mut self, now: Now) {
        let is_fresh = |at: Instant| now.steady < at + AGENTS_PAUSE;
        if self.looking_for > 0 || self.looked_for_agents.is_some_and(is_fresh) {
            return;
        }
        self.looked_for_agents = Some(now.steady);
        // The person may have turned one on or off.
        let mut known = std::mem::take(&mut self.agents);
        for kind in self.engine.agents() {
            let agent = known.remove(kind.as_str()).unwrap_or_default();
            self.agents.insert(kind.to_string(), agent);
        }
        self.looking_for = self.agents.len();
        for kind in self.agents.keys() {
            let (kind, engine) = (HarnessId(kind.clone()), self.engine.clone());
            let job = async move {
                let status = jobs::status(&*engine, kind.clone()).await;
                Done::Status(kind, status)
            };
            self.out.push(Out::Start(job.boxed()));
        }
    }

    /// A phone has the settings open: what isn't heard of by itself.
    fn look_at_sign_ins(&mut self) {
        let what = |(name, agent): (&String, &Agent)| {
            let what = match name.as_str() {
                // It may have been signed in, or given a key, while nobody was here to hear it.
                _ if agent.is_signed_out => Again::All,
                HarnessId::CODEX => Again::SignIn,
                _ => return None,
            };
            Some((HarnessId(name.clone()), what))
        };
        let there = self.agents.iter().filter(|(_, agent)| agent.is_installed);
        let all: Vec<_> = there.filter_map(what).collect();
        for (kind, what) in all {
            self.look_again_at(&kind, what);
        }
    }

    fn look_again_at(&mut self, kind: &HarnessId, what: Again) {
        if !self.agents.contains_key(kind.as_str()) {
            return;
        }
        if let Some(more) = self.looks_again.get_mut(kind.as_str()) {
            *more = (*more).max(Some(what));
            return;
        }
        self.looks_again.insert(kind.to_string(), None);
        let is_shown = self.conns.values().any(|one| one.follows_settings);
        let (kind, engine) = (kind.clone(), self.engine.clone());
        let job = async move {
            let status = match what {
                Again::All => jobs::status(&*engine, kind.clone()).await,
                Again::SignIn => None,
            };
            let sign_in = if is_shown && kind.as_str() == HarnessId::CODEX {
                let asked = tokio::time::timeout(PROBE_TIME, engine.sign_in_of(kind.clone()));
                Some(asked.await.ok().flatten())
            } else {
                None
            };
            Done::Again {
                agent: kind,
                what,
                status,
                sign_in,
            }
        };
        self.out.push(Out::Start(job.boxed()));
    }

    fn take_status(&mut self, kind: HarnessId, status: Option<HarnessStatus>) {
        let Some(agent) = self.agents.get_mut(kind.as_str()) else {
            return;
        };
        if let Some(status) = status {
            agent.take_status(&status);
        }
        if !agent.is_installed || agent.is_signed_out || agent.is_coming {
            return;
        }
        agent.is_coming = agent.models.is_empty();
        self.asked_models += 1;
        let asked = self.asked_models;
        let engine = self.engine.clone();
        let cwd = self.machine.home.to_string_lossy().into_owned();
        let job = async move {
            let offers = jobs::offers(&*engine, kind.clone()).await;
            let harness = kind.clone();
            let ask = Request::ListCommands {
                harness,
                cwd,
                thread_id: None,
            };
            let commands = match engine.ask(ask).await {
                Ok(Response::Commands { commands }) => commands,
                _ => Vec::new(),
            };
            Done::Offers(kind, asked, offers, Some(commands))
        };
        self.out.push(Out::Start(job.boxed()));
    }

    /// They, or what pays for them, changed. (Those of an agent nobody looked at yet are asked for then.)
    fn look_at_models(&mut self, kind: &HarnessId) {
        let Some(agent) = self.agents.get_mut(kind.as_str()) else {
            return;
        };
        if agent.models.is_empty() && !agent.is_coming {
            return;
        }
        self.asked_models += 1;
        let asked = self.asked_models;
        let (kind, engine) = (kind.clone(), self.engine.clone());
        let job = async move {
            let offers = jobs::offers(&*engine, kind.clone()).await;
            Done::Offers(kind, asked, offers, None)
        };
        self.out.push(Out::Start(job.boxed()));
    }

    /// Only while a phone is here, and not again and again.
    fn ask_limits(&mut self, now: Now) {
        if !self.all_in().iter().any(|(_, is_phone)| *is_phone) {
            return;
        }
        // One turned off since is still in `self.agents`.
        let on = self.engine.agents();
        for (name, agent) in &mut self.agents {
            let says = [
                HarnessId::CLAUDE,
                HarnessId::CODEX,
                HarnessId::ANTIGRAVITY,
                HarnessId::OPENCODE,
            ];
            let asked = self.asked_limits.get(name);
            if !says.contains(&name.as_str())
                || !on.iter().any(|kind| kind.as_str() == name.as_str())
                || !agent.is_installed
                || agent.is_signed_out
                || agent.limits_are_coming
                || asked.is_some_and(|at| now.steady < *at + LIMITS_PAUSE)
            {
                continue;
            }
            agent.limits_are_coming = true;
            self.asked_limits.insert(name.clone(), now.steady);
            let (kind, engine) = (HarnessId(name.clone()), self.engine.clone());
            let job = async move {
                let request = Request::PlanLimits {
                    harness: kind.clone(),
                    refresh: false,
                };
                let info = match engine.ask(request).await {
                    Ok(Response::AgentInfo { info }) => Some(info),
                    _ => None,
                };
                Done::Limits(kind, info)
            };
            self.out.push(Out::Start(job.boxed()));
        }
    }

    /// To phones: what each agent offers for a new chat, and its limits.
    fn say_agents(&mut self) {
        let mut all = Vec::new();
        for (name, agent) in self.agents.iter().filter(|(_, agent)| agent.is_installed) {
            let kind = HarnessId(name.clone());
            let of = |said| (said, name.clone(), None);
            let options = agent.wire_options(&kind, None, &self.engine.usual(&kind));
            all.push((of(Said::Options), Event::Options { options }));
            let commands = agent.wire_commands(&kind, None);
            all.push((of(Said::Commands), Event::Commands { commands }));
            if let Some(usage) = agent.wire_limits(&kind) {
                all.push((of(Said::Usage), Event::Usage { usage }));
            }
        }
        let phones = self.all_in().into_iter().filter(|(_, is_phone)| *is_phone);
        for (conn, _) in phones {
            for (of, event) in &all {
                self.say_new(conn, of.clone(), event.clone());
            }
            let watched: Vec<_> = self.conns[&conn].watches.iter().collect();
            for thread in watched
                .iter()
                .map(|it| it.thread.clone())
                .collect::<Vec<_>>()
            {
                self.say_around(conn, &thread);
            }
        }
    }

    // Requests

    fn asked(&mut self, conn: u64, device: &str, is_phone: bool, asked: Asked, now: Now) {
        if !asked.is_within_limits() {
            return self.refuse_size(conn, &asked);
        }
        if let Some(id) = asked.press() {
            let id = id.to_owned();
            let too_long = match &asked {
                Asked::ChangeNote { change, .. } if notes::is_too_long(change) => {
                    Some(notes::TOO_LONG)
                }
                Asked::ArtifactEdit {
                    edit: ArtifactEdit::Rename { title },
                    ..
                } if title.len() > MAX_TITLE_BYTES => Some("That name is too long."),
                _ => None,
            };
            if let Some(why) = too_long {
                let problem = Some(why.to_owned());
                return self.say(conn, Event::Done { id, problem });
            }
            let since = self.conns.get(&conn).map(|one| one.since);
            let has_read = since.is_some_and(|since| now.steady.duration_since(since) >= READ_TIME);
            let press = Press {
                id,
                asked,
                is_phone,
                read: has_read.then_some(now),
            };
            return self.press(conn, device, press, now);
        }
        match asked {
            Asked::Ping {} => self.say(conn, Event::Pong {}),
            Asked::Watch { chat, have, most } => {
                let thread = ThreadId(engine_id(chat));
                let watch = Watch {
                    chat,
                    thread,
                    have,
                    most,
                };
                self.watch(conn, watch, now);
            }
            Asked::Unwatch { chat } => {
                self.unwatch(conn, chat);
                self.mark_unwatched(now);
            }
            Asked::Seen { chat } => {
                let thread = ThreadId(engine_id(chat));
                if self.work.saw(&thread) {
                    self.list_at.get_or_insert(now.steady);
                    self.is_different(&thread, now);
                }
            }
            Asked::Folders { id, path } => {
                let (home, recent) = (self.machine.home.clone(), self.work.recent());
                let busy = Event::Folders {
                    id: id.clone(),
                    folders: aere_wire::Folders {
                        problem: Some("That machine is still looking. Try again.".into()),
                        ..Default::default()
                    },
                };
                let look = jobs::look(path, home, recent, is_phone);
                let job = look.map(|folders| Event::Folders { id, folders });
                self.look(conn, busy, job.boxed());
            }
            Asked::File { id, part } => {
                let busy = Event::File {
                    id: id.clone(),
                    state: FileState {
                        have: 0,
                        problem: None,
                    },
                };
                let took = jobs::take_part(self.files.clone(), device.to_owned(), part, now);
                let job = took.map(|state| Event::File { id, state });
                self.look(conn, busy, job.boxed());
            }
            Asked::Usage {} => {
                self.ask_limits(now);
                self.say_agents();
            }
            Asked::Media { id, chat, .. } if !self.watches(conn, chat) => {
                let media = Media::new(MediaState::Offline);
                self.say(conn, Event::Media { id, media });
            }
            // Another machine's person looks at them there.
            Asked::Artifact { .. }
            | Asked::Notes { .. }
            | Asked::Note { .. }
            | Asked::Settings { .. }
            | Asked::ChangeKey { .. }
            | Asked::Plugins { .. }
                if !is_phone => {}
            Asked::Plugins { agent } => {
                let agent = agent.as_deref().and_then(plugins::known);
                if let Some(one) = self.conns.get_mut(&conn) {
                    (one.follows_plugins, one.plugins) = (agent.clone(), None);
                }
                if let Some(agent) = agent {
                    self.look_at_plugins(&agent, AgentRead::Again);
                }
            }
            Asked::Settings { on } => {
                if let Some(one) = self.conns.get_mut(&conn) {
                    (one.follows_settings, one.settings) = (on, None);
                }
                self.say_settings();
                if on {
                    self.look_at_sign_ins();
                }
            }
            Asked::ChangeKey { id, change } => self.change_key(conn, id, change),

            Asked::Artifact { id, chat, ask } => self.show_artifact(conn, id, chat, ask, now),
            Asked::ProjectSettings { id, project } => {
                let none = Event::ProjectSettings {
                    id: id.clone(),
                    settings: None,
                };
                let known = self.work.project(&engine_id(project));
                let known = known.filter(|_| is_phone);
                let known = known.map(|project| (project.id.clone(), self.models_of(project)));
                if let Some(one) = self.conns.get_mut(&conn) {
                    one.setup = known.as_ref().map(|(project, _)| setup::Follows {
                        project: project.clone(),
                        ask: id.clone(),
                        said: None,
                    });
                }
                let Some((project, models)) = known else {
                    return self.say(conn, none);
                };
                // (Whether a folder is there isn't heard of by itself.)
                self.setups.forget(&project);
                let (engine, home) = (self.engine.clone(), self.machine.home.clone());
                let logos = self.logos.clone();
                let job = async move {
                    for agent in engine.plugin_agents() {
                        // (It is one thing among others here.)
                        engine.agent(agent, AgentRead::Lately).await.ok();
                    }
                    let settings = setup::of(&*engine, project, &home, &logos).await.ok();
                    let settings = settings.map(|now| ProjectSettings { models, ..now });
                    Event::ProjectSettings { id, settings }
                };
                self.look(conn, none, job.boxed());
                self.keep_up(now);
            }
            Asked::Media { id, .. } => {
                let media = Media::new(MediaState::Missing);
                self.say(conn, Event::Media { id, media });
            }
            Asked::Notes { on } => {
                if let Some(one) = self.conns.get_mut(&conn) {
                    (one.follows_notes, one.notes) = (on, None);
                }
                self.keep_up(now);
                self.say_notes();
            }
            Asked::Note { id, owner, file } => {
                let none = Event::Note {
                    id: id.clone(),
                    text: None,
                };
                let Some(project) = self.owner(owner) else {
                    return self.say(conn, none);
                };
                let read = notes::read(self.engine.clone(), project, file);
                let job = read.map(|text| Event::Note { id, text });
                self.look(conn, none, job.boxed());
            }
            Asked::Port { stream, message } => {
                self.hear_port(conn, device, is_phone, stream, message, now);
            }
            Asked::Stream { stream, message } => {
                self.hear_stream(conn, device, (stream, message), now);
            }
            Asked::Mutual { about } if self.conns[&conn].is_direct && !is_phone => {
                let guest = self.conns[&conn].guest;
                self.gate.is_mutual(guest, now);
                self.out.push(Out::Save);
                let device = device.to_owned();
                self.out.push(Out::Mutual { device, about });
                // Its agents may work here from now on.
                self.say_grants();
            }
            // One that came directly before may be here over SSH this time.
            Asked::ForgetMe {} if self.conns[&conn].is_direct || self.came_directly(device) => {
                let guest = self.conns[&conn].guest;
                self.gate.forget_me(guest, device);
                self.out.push(Out::Save);
                if self.gate.devices().iter().any(|known| known.id == device) {
                    // Only this try is over: what it could do before stays, and another line of it too.
                    self.put_out(conn, Ending::Removed, now);
                } else {
                    self.forget(device, Ending::Removed, now);
                }
            }
            // One that only comes over SSH stays in the list, as anybody does who can sign in here. What it was allowed besides is over,
            // with the terminals that it opened.
            Asked::ForgetMe {} => {
                self.gives_back(device, now);
            }
            Asked::AskAgain {} if self.conns[&conn].is_direct => {
                self.gate.ask_again(device);
                self.end(conn, now);
            }
            _ => {}
        }
    }

    fn watches(&self, conn: u64, chat: Id) -> bool {
        self.conns[&conn].watches.iter().any(|it| it.chat == chat)
    }

    fn came_directly(&self, device: &str) -> bool {
        let mut devices = self.gate.devices().iter();
        devices.any(|one| one.id == device && one.is_direct)
    }

    fn refuse_size(&mut self, conn: u64, asked: &Asked) {
        match asked {
            Asked::Port {
                stream,
                message: PortMessage::Open { .. },
            } => self.shut(conn, *stream),
            Asked::File { id, .. } if asked.has_short_id() => {
                let (id, have) = (id.clone(), 0);
                let problem = Some("It\u{2019}s too big to send.".to_owned());
                let state = FileState { have, problem };
                self.say(conn, Event::File { id, state });
            }
            Asked::ChangeKey { id, .. } if asked.has_short_id() => {
                let (id, answer) = (id.clone(), key_problem("That\u{2019}s too long for a key."));
                self.say(conn, Event::KeyChanged { id, answer });
            }
            _ => {
                // An id that is too long isn't sent back.
                if let Some(id) = asked.press().filter(|_| asked.has_short_id()) {
                    let (id, problem) = (id.to_owned(), Some(TOO_LONG.to_owned()));
                    self.say(conn, Event::Done { id, problem });
                }
            }
        }
    }

    /// It isn't kept with the presses: it has a key in it. One that is sent twice is only kept twice.
    fn change_key(&mut self, conn: u64, id: String, change: KeyChange) {
        let busy = Event::KeyChanged {
            id: id.clone(),
            answer: key_problem("That machine is busy. Try again."),
        };
        // One at a time, over all lines: it asks a service, and goes on without the line it came on.
        // One is taken away also while another is tried, after those that go before it.
        let engine = self.engine.clone();
        let removes = self.removes_key.clone();
        let turn = match &change {
            KeyChange::Put { .. } => match self.puts_key.clone().try_lock_owned() {
                Ok(turn) => Some(turn),
                Err(_) => return self.say(conn, busy),
            },
            KeyChange::Remove { .. } => None,
        };
        let job = async move {
            let change = async move {
                let _turn = match turn {
                    Some(turn) => turn,
                    None => removes.lock_owned().await,
                };
                settings::change_key(engine, change).await
            };
            let answer = tokio::spawn(change).await;
            let answer = answer.unwrap_or_else(|_| key_problem(jobs::CANT_DO));
            Event::KeyChanged { id, answer }
        };
        self.look(conn, busy, job.boxed());
    }

    fn shut(&mut self, conn: u64, stream: i64) {
        let problem = Some(PortProblem::Refused);
        let message = PortMessage::Shut { problem };
        self.say(conn, Event::Port { stream, message });
    }

    /// Something that takes a moment and changes nothing. Only so many at once.
    fn look(&mut self, conn: u64, busy: Event, job: BoxFuture<'static, Event>) {
        let Some(one) = self.conns.get_mut(&conn) else {
            return;
        };
        if one.looks >= MAX_LOOKS {
            return self.say(conn, busy);
        }
        one.looks += 1;
        let job = job.map(move |event| Done::Look { conn, event });
        self.out.push(Out::Start(job.boxed()));
    }

    // Presses: each once, in the order they came, whatever connection they came on

    fn press(&mut self, conn: u64, device: &str, press: Press, now: Now) {
        let one = self.devices.entry(device.to_owned()).or_default();
        if let Some(problem) = one.presses.answer(&press.id) {
            let (id, problem) = (press.id, problem.map(str::to_owned));
            return self.say(conn, Event::Done { id, problem });
        }
        // Its answer comes when it is done.
        if one.doing.contains(&press.id) {
            return;
        }
        if one.doing.len() > MAX_QUEUED {
            let (id, problem) = (press.id, Some("That machine is busy. Try again.".into()));
            return self.say(conn, Event::Done { id, problem });
        }
        one.doing.insert(press.id.clone());
        if let Asked::NewChat { chat, .. } = press.asked {
            one.begins.insert(press.id.clone(), chat);
        }
        // Stop waits for nothing, but for a chat that is still being made.
        if let Asked::Stop { chat, .. } = press.asked
            && !one.begins.values().any(|begun| *begun == chat)
        {
            let thread = ThreadId(engine_id(chat));
            if self.state == Follow::Here && !self.work.threads.contains_key(&thread) {
                return self.finish(device, &press.id, None, now);
            }
            let stop = jobs::stop(self.engine.clone(), thread);
            tracing::debug!("a device stops a turn");
            let stop = stop.map(|problem| (problem, None));
            return self.start_press(device, press.id, stop.boxed());
        }
        // Neither does that.
        if let Asked::StopWork { chat, machine, .. } = press.asked {
            let thread_id = ThreadId(engine_id(chat));
            let thread = self.work.threads.get(&thread_id);
            let on = thread.and_then(|thread| {
                let mut all = thread.on_machines.iter();
                all.find(|on| machine_id(&on.id) == machine)
            });
            let Some(on) = on else {
                // It has stopped already, unless it isn't known yet what there is.
                let is_known = self.state == Follow::Here;
                let problem = (!is_known).then(|| "That machine is busy. Try again.".into());
                return self.finish(device, &press.id, problem, now);
            };
            let machine = on.id.clone();
            let stop = Request::StopMachineWork { thread_id, machine };
            let stop = jobs::ask(self.engine.clone(), stop);
            let stop = stop.map(|problem| (problem, None));
            return self.start_press(device, press.id, stop.boxed());
        }
        // It waits for nothing in a chat, and nothing there for it.
        if let Asked::SignIn { run, ask, .. } = press.asked {
            let done = match press.is_phone {
                true => self.engine.sign_in(device, run, ask),
                false => Err(CANT.to_owned()),
            };
            // (What was said before could come again before anybody looks.)
            self.say_sign_ins();
            return self.finish(device, &press.id, done.err(), now);
        }
        if let Asked::AskGrant { ask, .. } = press.asked {
            let problem = self.wants(device, ask, now);
            return self.finish(device, &press.id, problem, now);
        }
        if let Asked::ChangePlugin {
            agent,
            item,
            change,
            ..
        } = press.asked
        {
            let known = plugins::known(&agent).filter(|_| press.is_phone);
            let Some(agent) = known else {
                return self.finish(device, &press.id, Some(CANT.to_owned()), now);
            };
            let asked = plugins::Asked {
                device: device.to_owned(),
                id: press.id,
                item,
                change,
            };
            self.plugin_turns.push(agent, asked);
            return self.next_plugin_changes();
        }
        one.queue.push_back(press);
        self.next_press(device, now);
    }

    fn next_plugin_changes(&mut self) {
        for (agent, asked, is_over) in self.plugin_turns.next() {
            let (engine, logos) = (self.engine.clone(), self.logos.clone());
            let plugins::Asked {
                device,
                id,
                item,
                change,
            } = asked;
            let out = is_over.clone();
            let job = async move {
                let changed = plugins::change(&*engine, &agent, &item, change, is_over).await;
                let problem = match changed {
                    plugins::Changed::Said(problem) => problem,
                    plugins::Changed::NotBegun => {
                        return (Some(jobs::CANT_DO.to_owned()), Some(Fresh::NotBegun));
                    }
                };
                let now = engine.agent(agent.clone(), AgentRead::No).await.ok();
                let fresh = now.map(|now| Fresh::Plugins(agent, plugins::rows(&now, &logos)));
                (problem, fresh)
            };
            self.start_press_within(PLUGIN_TIME, out, &device, id, job.boxed());
        }
    }

    fn next_presses(&mut self, now: Now) {
        for device in self.devices.keys().cloned().collect::<Vec<_>>() {
            self.next_press(&device, now);
        }
        self.rest();
    }

    fn next_press(&mut self, device: &str, now: Now) {
        while let Some(one) = self.devices.get(device) {
            // Before the chats are known, nothing about them can be answered.
            if one.busy.is_some() || self.state != Follow::Here {
                return;
            }
            // Nor can a chat begin before the agents are.
            let next = one.queue.front().map(|press| &press.asked);
            let begins = match next.filter(|_| self.looking_for > 0) {
                Some(Asked::NewChat { agent, project, .. }) => Some((agent.clone(), *project)),
                Some(Asked::Send {
                    next: Some(next),
                    project,
                    ..
                }) => Some((Some(next.agent.clone()), Some(*project))),
                Some(Asked::Send {
                    project,
                    chat: None,
                    ..
                }) if self.coordinator(*project).is_none() => Some((None, Some(*project))),
                _ => None,
            };
            if let Some((wish, project)) = begins {
                // Another one is only taken when the first is known not to be there.
                let wish = wish.map(HarnessId);
                let is_new_chat = matches!(next, Some(Asked::NewChat { .. }));
                let of_threads = || self.agent_of_threads(project.filter(|_| is_new_chat));
                let first = wish.or_else(of_threads).or_else(|| self.last_agent());
                if !first.is_some_and(|kind| self.is_ready(kind.as_str())) {
                    return;
                }
            }
            let next = self.devices.get_mut(device);
            let Some(press) = next.and_then(|one| one.queue.pop_front()) else {
                return;
            };
            // The person may have taken it away while this waited.
            let begun = if self.gate.is_still_allowed(device) {
                self.begin(device, press.asked, press.is_phone, press.read, now)
            } else {
                Begun::no(NOT_ALLOWED)
            };
            match begun {
                Begun::Done(problem) => self.finish(device, &press.id, problem, now),
                Begun::Job(job) => {
                    if let Some(one) = self.devices.get_mut(device) {
                        one.busy = Some(press.id.clone());
                    }
                    self.start_press(device, press.id, job);
                }
            }
        }
    }

    fn start_press(
        &mut self,
        device: &str,
        id: String,
        job: BoxFuture<'static, (Problem, Option<Fresh>)>,
    ) {
        self.start_press_within(PRESS_TIME, Arc::default(), device, id, job);
    }

    /// `is_over`: set once nobody waits any more, for a job that may not have begun by then.
    fn start_press_within(
        &mut self,
        time: Duration,
        is_over: Arc<AtomicBool>,
        device: &str,
        id: String,
        job: BoxFuture<'static, (Problem, Option<Fresh>)>,
    ) {
        let device = device.to_owned();
        let job = async move {
            // On its own: what was begun is done to its end, though nobody waits any more.
            let no = |why: &str| (Some(why.to_owned()), None);
            let (problem, fresh) = match tokio::time::timeout(time, tokio::spawn(job)).await {
                Ok(Ok(done)) => done,
                Ok(Err(_)) => no(jobs::CANT_DO),
                Err(_) => {
                    is_over.store(true, Ordering::SeqCst);
                    no("That took too long. Look on that machine whether it was done.")
                }
            };
            Done::Press {
                device,
                id,
                problem,
                fresh,
            }
        };
        self.out.push(Out::Start(job.boxed()));
    }

    /// The device may ask for it again. (It may be in again by now.)
    fn was_not_begun(&mut self, device: &str, id: &str, problem: Problem) {
        let Some(one) = self.devices.get_mut(device) else {
            return;
        };
        one.doing.remove(id);
        for conn in self.conns_of(device) {
            let (id, problem) = (id.to_owned(), problem.clone());
            self.say(conn, Event::Done { id, problem });
        }
    }

    fn finish(&mut self, device: &str, id: &str, problem: Problem, now: Now) {
        let Some(one) = self.devices.get_mut(device) else {
            return;
        };
        one.doing.remove(id);
        let begun = one.begins.remove(id);
        one.presses.note(id, problem.clone());
        for conn in self.conns_of(device) {
            let (id, problem) = (id.to_owned(), problem.clone());
            self.say(conn, Event::Done { id, problem });
        }
        if let Some(chat) = begun {
            self.has_begun(device, chat, now);
        }
    }

    fn begin(
        &mut self,
        device: &str,
        asked: Asked,
        is_phone: bool,
        read: Option<Now>,
        now: Now,
    ) -> Begun {
        let engine = self.engine.clone();
        let message = |text: String, files: Option<Vec<Id>>| Message {
            text,
            files: files.unwrap_or_default(),
            device: device.to_owned(),
            received: self.files.clone(),
        };
        // Which chat it is about, and that there is one.
        let thread = |chat: Id| self.work.threads.get(&ThreadId(engine_id(chat)));
        match asked {
            Asked::Send { text, .. } if text.is_empty() => Begun::Done(None),
            Asked::Send { next: Some(_), .. } if !is_phone => Begun::no(CANT),
            // There is none that another agent could go on with.
            Asked::Send {
                next: Some(_),
                chat: None,
                ..
            } => Begun::no(GONE),
            Asked::Send {
                project,
                chat: None,
                text,
                files,
                ..
            } => {
                let Some(known) = self.work.project(&engine_id(project)) else {
                    return Begun::no(NO_PROJECT);
                };
                let id = known.id.clone();
                let chat = self.coordinator(project);
                let agent = match chat {
                    Some(thread) => Some(thread.harness.clone()),
                    None => self.any_agent(),
                };
                let Some(agent) = agent else {
                    return Begun::no(NO_AGENT);
                };
                let message = message(text, files);
                let answers = match chat.and_then(|chat| self.answered(chat, &message, read)) {
                    Some(Answered::Form(form)) => {
                        return self.fill_in(form, message, is_phone, now);
                    }
                    Some(Answered::Request(request)) => Some(request),
                    None => None,
                };
                Begun::job(jobs::send_to_coordinator(
                    engine, id, agent, is_phone, message, answers,
                ))
            }
            Asked::Send {
                project,
                chat: Some(chat),
                text,
                files,
                next,
                ..
            } => match thread(chat) {
                // (Outside projects another one goes on in a chat of its own: [`Asked::NewChat`].)
                Some(_) if next.is_some() && project == Id::NO_PROJECT => Begun::no(CANT),
                Some(thread) if self.work.project_of(thread) == project => {
                    let (thread, message) = (thread.clone(), message(text, files));
                    match next.map(|next| self.next_in_chat(&thread, next)) {
                        Some(Err(problem)) => return Begun::Done(Some(problem)),
                        Some(Ok(next)) => {
                            return Begun::job(jobs::hand_on(engine, thread.id, next, message));
                        }
                        None => {}
                    }
                    let answers = match self.answered(&thread, &message, read) {
                        Some(Answered::Form(form)) => {
                            return self.fill_in(form, message, is_phone, now);
                        }
                        Some(Answered::Request(request)) => Some(request),
                        None => None,
                    };
                    Begun::job(jobs::send(engine, thread, message, answers))
                }
                _ if project != Id::NO_PROJECT
                    && self.work.project(&engine_id(project)).is_none() =>
                {
                    Begun::no(NO_PROJECT)
                }
                _ => Begun::no(GONE),
            },
            Asked::NewChat { text, .. } if text.trim().is_empty() => {
                Begun::no("Write a message first.")
            }
            Asked::NewChat {
                chat,
                folder,
                agent,
                text,
                setup,
                files,
                project,
                ..
            } => {
                let setup = setup.unwrap_or_default();
                let project = project.filter(|project| *project != Id::NO_PROJECT);
                // Another agent for a chat that is there. A project's thread is never that.
                let goes_on_from = match setup.goes_on_from.filter(|_| project.is_none()) {
                    None => None,
                    Some(_) if !is_phone => return Begun::no(CANT),
                    Some(from) => match thread(from) {
                        Some(from) if self.work.is_plain(from) => Some(from.id.clone()),
                        // Asked for again, once it was made.
                        None if thread(chat).is_some() => None,
                        _ => return Begun::no(GONE),
                    },
                };
                let place = match (project, folder.filter(|folder| !folder.trim().is_empty())) {
                    (Some(project), _) => match self.work.project(&engine_id(project)) {
                        Some(project) => Place::Project(project.id.clone()),
                        None => return Begun::no(NO_PROJECT),
                    },
                    (None, Some(folder)) => Place::Folder(self.typed(folder, is_phone)),
                    (None, None) => Place::Nowhere,
                };
                let picked = match agent {
                    None => self.picked_for_threads(project),
                    Some(_) => None,
                };
                if let Some(picked) = picked.filter(|kind| !self.is_ready(kind.as_str())) {
                    let name = agent_name(picked.as_str());
                    return Begun::no(&format!(
                        "{name} is this project\u{2019}s agent for threads, and it isn\u{2019}t set up on that machine. Pick another one."
                    ));
                }
                let Some(agent) = self.agent_for(agent, project) else {
                    return Begun::no(NO_AGENT);
                };
                let start = Start {
                    id: ThreadId(engine_id(chat)),
                    place,
                    goes_on_from,
                    offers: self.offers_of(&agent),
                    agent,
                    picks: setup.picks,
                    own_copy: setup.own_copy,
                    picker: Picker {
                        is_phone,
                        is_sure: setup.is_sure == Some(true),
                    },
                    message: message(text, files),
                    begins: self.begins.clone(),
                };
                Begun::job(jobs::start(engine, start))
            }
            Asked::Stop { chat, .. } => Begun::job(jobs::stop(engine, ThreadId(engine_id(chat)))),
            Asked::Answer {
                chat,
                request,
                option,
                words,
                ..
            } => {
                let thread = ThreadId(engine_id(chat));
                if !self.work.threads.contains_key(&thread) {
                    return Begun::no(GONE);
                }
                let answer = match (&option, &words) {
                    (Some(option), _) => Answer::Option(option),
                    (None, Some(words)) => Answer::Words(words),
                    (None, None) => return Begun::no(NOT_WAITING),
                };
                let ask = self.work.asks.of(&thread).first();
                let item = ask.and_then(|ask| self.live.get(&thread)?.chat.step_of(ask));
                let asks = &mut self.work.asks;
                let told = asks.answer(&thread, &request, answer, is_phone, item, now.steady);
                self.told(&thread, told, now)
            }
            Asked::Approve {
                chat,
                request,
                keys,
                ..
            } => {
                let thread = ThreadId(engine_id(chat));
                if !self.work.threads.contains_key(&thread) {
                    return Begun::no(GONE);
                }
                match self.work.asks.approve(&thread, &request, keys) {
                    Ok(yes) => Begun::job(jobs::approve(engine, yes)),
                    Err(problem) => Begun::Done(Some(problem)),
                }
            }
            Asked::Move {
                chat,
                request,
                back,
                ..
            } => {
                let thread = ThreadId(engine_id(chat));
                if !self.work.threads.contains_key(&thread) {
                    return Begun::no(GONE);
                }
                let told = (self.work.asks).go(&thread, &request, back, now.steady);
                self.told(&thread, told, now)
            }
            Asked::Card { action, .. } if is_phone && !phone_may_press(action.as_deref()) => {
                Begun::no(ONLY_ON_THE_HOST)
            }
            Asked::Card {
                chat,
                card,
                action,
                words,
                ..
            } => match thread(chat) {
                Some(thread) => {
                    let known = self.live.get(&thread.id);
                    let known = known.and_then(|live| live.chat.card(card));
                    let (chat, words) = (thread.clone(), words.unwrap_or_default());
                    Begun::job(jobs::press_card(engine, chat, card, known, action, words))
                }
                None => Begun::no(GONE),
            },
            Asked::Option {
                chat,
                option,
                value,
                is_sure,
                ..
            } => {
                let Some(thread) = thread(chat) else {
                    return Begun::no(GONE);
                };
                let offered = match self.agents.get(thread.harness.as_str()) {
                    Some(agent) => {
                        let usual = engine.usual(&thread.harness);
                        agent.options(&thread.harness, Some(thread), &usual)
                    }
                    None => Vec::new(),
                };
                let offers = |one: &&aere_wire::PickOption| one.id == option;
                let Some(offered) = offered.iter().find(offers).filter(|offered| {
                    let mut choices = offered.choices.iter();
                    choices.any(|choice| choice.value == value)
                }) else {
                    return Begun::no("This chat doesn\u{2019}t offer that any more.");
                };
                let is_sure = is_sure == Some(true);
                if !(Picker { is_phone, is_sure }).may(&value, offered) {
                    return Begun::no(ONLY_ON_THE_HOST);
                }
                let failed = format!("{} couldn\u{2019}t be changed right now.", offered.name);
                match agents::set(thread, &option, &value) {
                    Some(request) => Begun::job(async move {
                        let took = engine.ask(request).await;
                        took.err().map(|_| failed)
                    }),
                    None => Begun::Done(Some(failed)),
                }
            }
            Asked::Edit { chat, edit, .. } => {
                let Some(thread) = thread(chat) else {
                    let is_done = matches!(edit, ChatEdit::Close {} | ChatEdit::Delete {});
                    return Begun::Done((!is_done).then(|| GONE.into()));
                };
                if thread.is_coordinator() {
                    return Begun::no(COORDINATOR_STAYS);
                }
                let is_plain = self.work.is_plain(thread);
                let is_resolved = thread.status == ThreadStatus::Archived || thread.is_resolved();
                let thread_id = thread.id.clone();
                let request = match edit {
                    ChatEdit::Rename { title } => {
                        let title = one_line(&title, 80);
                        if title.is_empty() {
                            return Begun::no("It needs a name.");
                        }
                        Request::RenameThread { thread_id, title }
                    }
                    ChatEdit::Resolve {} | ChatEdit::Reopen {} if is_plain => {
                        return Begun::no("Only a project's threads can do that.");
                    }
                    ChatEdit::Close {} if !is_plain => {
                        return Begun::no("A thread is resolved or deleted, not closed.");
                    }
                    ChatEdit::Resolve {} | ChatEdit::Close {} if is_resolved => {
                        return Begun::Done(None);
                    }
                    ChatEdit::Close {} => Request::ArchiveThread {
                        thread_id,
                        force: false,
                    },
                    ChatEdit::Resolve {} => {
                        return Begun::job(jobs::resolve(engine, thread.clone(), true));
                    }
                    ChatEdit::Reopen {} => {
                        return Begun::job(jobs::resolve(engine, thread.clone(), false));
                    }
                    ChatEdit::Delete {} => Request::DeleteThread { thread_id },
                    // No row says that there is something ([`Row::merge`]).
                    ChatEdit::BringIn { .. } => {
                        return Begun::no(
                            "There\u{2019}s nothing new on that thread\u{2019}s branch to bring in.",
                        );
                    }
                };
                Begun::job(jobs::ask(engine, request))
            }
            Asked::Queue {
                chat, item, edit, ..
            } => {
                let Some(thread) = thread(chat) else {
                    return Begun::no(GONE);
                };
                let gone = "That message isn\u{2019}t waiting any more.";
                let Ok(id) = u64::try_from(item) else {
                    return Begun::no(gone);
                };
                let thread_id = thread.id.clone();
                let request = match edit {
                    QueueEdit::SendNow => Request::SendQueued { thread_id, id },
                    QueueEdit::TakeBack | QueueEdit::Remove => Request::Dequeue { thread_id, id },
                };
                Begun::job(async move {
                    let took = engine.ask(request).await;
                    took.err().map(|_| gone.to_owned())
                })
            }
            Asked::Project { change, .. } => self.change_project(change, is_phone, now),
            Asked::Register { .. } => Begun::no("A setup link can't be used for that machine yet."),
            Asked::Alerts { on: false, .. } => Begun::Done(None),
            Asked::Alerts { .. } | Asked::TryAlert { .. } => {
                Begun::no("That machine can\u{2019}t send alerts yet.")
            }
            Asked::ChangeNote { .. } | Asked::ArtifactEdit { .. } | Asked::ChangeSetting { .. }
                if !is_phone =>
            {
                Begun::no(CANT)
            }
            Asked::ChangeSetting { change, .. } => self.change_setting(change),
            Asked::ChangeNote { change, .. } => self.change_note(change),
            Asked::ArtifactEdit {
                project,
                artifact,
                edit,
                ..
            } => self.change_artifact(project, artifact, edit),
            _ => Begun::Done(None),
        }
    }

    /// What a message to a chat is the answer to: all that is asked there. A project's own chat shows its threads' questions too.
    /// `read`: when it came, if the person could have read that.
    fn answered(&self, chat: &Thread, message: &Message, read: Option<Now>) -> Option<Answered> {
        let read = read?;
        if !loft_protocol::can_be_answer(&message.text) {
            return None;
        }
        let asks = &self.work.asks;
        let is_asked_elsewhere = || {
            let mut threads = self.work.threads.values();
            chat.is_coordinator()
                && threads.any(|one| {
                    one.project_id == chat.project_id
                        && one.id != chat.id
                        && asks.of(&one.id).iter().any(Waiting::is_question)
                })
        };
        // What a reviewer held back is only ever pressed.
        let mut waited_for = asks.of(&chat.id).iter().filter(|ask| !ask.is_held());
        let (Some(only), None) = (waited_for.next(), waited_for.next()) else {
            return None;
        };
        let answered = only.for_a_message(&chat.harness, read)?;
        // Files have no place in a form.
        let is_message = matches!(answered, Answered::Form { .. }) && !message.files.is_empty();
        (!is_message && !is_asked_elsewhere()).then_some(answered)
    }

    fn fill_in(
        &mut self,
        (thread, question): (ThreadId, String),
        message: Message,
        is_phone: bool,
        now: Now,
    ) -> Begun {
        let words = [message.text];
        let words = Answer::Words(&words);
        let asks = &mut self.work.asks;
        let told = asks.answer(&thread, &question, words, is_phone, None, now.steady);
        self.told(&thread, told, now)
    }

    fn told(
        &mut self,
        thread: &ThreadId,
        told: Result<Option<Request>, String>,
        now: Now,
    ) -> Begun {
        match told {
            Err(problem) => Begun::Done(Some(problem)),
            Ok(Some(request)) => {
                let engine = self.engine.clone();
                Begun::job(async move {
                    let took = engine.ask(request).await;
                    took.err().map(|_| NOT_WAITING.to_owned())
                })
            }
            // Another question is shown now.
            Ok(None) => {
                self.is_different(thread, now);
                self.list_at.get_or_insert(now.steady + LIST_PAUSE);
                Begun::Done(None)
            }
        }
    }

    fn typed(&self, path: String, is_phone: bool) -> Typed {
        let projects = self.work.shown_projects();
        let folders = projects.flat_map(|project| {
            let of = |folder: &loft_protocol::WorkFolder| {
                let path = PathBuf::from(&folder.path);
                (project.id.clone(), project.name.clone(), path)
            };
            project.folders.iter().map(of).collect::<Vec<_>>()
        });
        Typed {
            path,
            home: self.machine.home.clone(),
            recent: self.work.recent(),
            projects: folders.collect(),
            is_phone,
        }
    }

    fn coordinator(&self, project: Id) -> Option<&Thread> {
        self.work
            .coordinator(&self.work.project(&engine_id(project))?.id)
    }

    /// The one that was asked for, if it is there; without a wish the one of the project's threads, then the one used last.
    fn agent_for(&self, wish: Option<String>, project: Option<Id>) -> Option<HarnessId> {
        if let Some(wish) = wish {
            return self.is_ready(&wish).then_some(HarnessId(wish));
        }
        let of_threads = self.agent_of_threads(project);
        let of_threads = of_threads.filter(|kind| self.is_ready(kind.as_str()));
        of_threads.or_else(|| self.any_agent())
    }

    /// The one used last, if it is there, else any.
    fn any_agent(&self) -> Option<HarnessId> {
        let last = self.last_agent();
        last.filter(|kind| self.is_ready(kind.as_str()))
            .or_else(|| {
                let mut kinds = self.agents.keys();
                let kind = kinds.find(|kind| self.is_ready(kind));
                kind.cloned().map(HarnessId)
            })
    }

    fn is_ready(&self, kind: &str) -> bool {
        let agent = self.agents.get(kind);
        agent.is_some_and(|agent| agent.is_installed)
    }

    fn last_agent(&self) -> Option<HarnessId> {
        let last = self.work.threads.values().max_by_key(|it| it.created_at_ms);
        last.map(|it| it.harness.clone())
    }

    /// What the person picked for the project's threads. Another one never does their work unasked.
    fn picked_for_threads(&self, project: Option<Id>) -> Option<HarnessId> {
        let project = self.work.project(&engine_id(project?))?;
        project.defaults.agent.clone()
    }

    /// That, or the coordinator's.
    fn agent_of_threads(&self, project: Option<Id>) -> Option<HarnessId> {
        let coordinator = || self.coordinator(project?).map(|it| it.harness.clone());
        self.picked_for_threads(project).or_else(coordinator)
    }

    fn offers_of(&self, agent: &HarnessId) -> Offers {
        let known = self.agents.get(agent.as_str());
        let offers = known.map(|it| Offers {
            models: it.models.clone(),
            modes: it.modes.clone(),
            ..Offers::default()
        });
        offers.unwrap_or_default()
    }

    /// The agent that a phone wants to go on with a project's chat.
    fn next_in_chat(&self, thread: &Thread, next: NextAgent) -> Result<NextInChat, String> {
        if !self.is_ready(&next.agent)
            || !self
                .engine
                .agents()
                .iter()
                .any(|it| it.as_str() == next.agent)
        {
            let name = agent_name(&next.agent);
            return Err(format!(
                "{name} isn\u{2019}t set up on that machine any more."
            ));
        }
        let agent = HarnessId(next.agent);
        let project = self.work.project(thread.project_id.as_str());
        let project = project.filter(|_| thread.is_coordinator());
        let had = project.and_then(|it| it.defaults.picked(Seat::Coordinator, &agent));
        Ok(NextInChat {
            had: had.map(str::to_owned),
            offers: self.offers_of(&agent),
            agent,
            picks: next.picks,
            picker: Picker {
                is_phone: true,
                is_sure: next.is_sure == Some(true),
            },
        })
    }

    fn change_setting(&self, change: SettingChange) -> Begun {
        let step = match settings::step(&*self.engine, &self.agents, change) {
            Ok(step) => step,
            Err(problem) => return Begun::Done(Some(problem)),
        };
        let take = settings::take(self.engine.clone(), step);
        Begun::Job(take.map(|problem| (problem, Some(Fresh::Settings))).boxed())
    }

    /// What its coordinator and its threads use, for the page with a project's settings.
    fn models_of(&self, project: &loft_protocol::Project) -> Vec<aere_wire::PickOption> {
        let coordinator = self.work.coordinator(&project.id);
        let main = coordinator.map(|it| it.harness.clone());
        settings::models_of(project, main.or_else(|| self.any_agent()), &self.agents)
    }

    fn set_up(&self, project: Id, change: Setup) -> Begun {
        let Some(project) = self.work.project(&engine_id(project)) else {
            return Begun::no(NOT_OPEN);
        };
        let project = project.id.clone();
        let (engine, home) = (self.engine.clone(), self.machine.home.clone());
        let logos = self.logos.clone();
        let job = async move {
            let problem = setup::change(&engine, &project, change).await;
            if problem.is_some() {
                return (problem, None);
            }
            let now = setup::of(&*engine, project.clone(), &home, &logos)
                .await
                .ok();
            (None, now.map(|now| Fresh::Setup(project, now)))
        };
        Begun::Job(job.boxed())
    }

    fn change_project(&mut self, change: ProjectChange, is_phone: bool, now: Now) -> Begun {
        let engine = self.engine.clone();
        let known = |project: Id| self.work.project(&engine_id(project));
        match change {
            ProjectChange::Add {
                folder,
                name,
                id,
                icon,
                ..
            } => {
                let id = id.filter(|id| *id != Id::NO_PROJECT);
                let id = id.map_or_else(ProjectId::new, |id| ProjectId(engine_id(id)));
                let typed = self.typed(folder, is_phone);
                Begun::job(jobs::add_project(engine, id, typed, name, icon))
            }
            ProjectChange::Rename { project, name } => {
                let Some(project) = known(project) else {
                    return Begun::no(NOT_OPEN);
                };
                let name = one_line(&name, 200);
                if name.is_empty() {
                    return Begun::no("A project needs a name.");
                }
                let project_id = project.id.clone();
                Begun::job(jobs::ask(
                    engine,
                    Request::RenameProject { project_id, name },
                ))
            }
            ProjectChange::Remove { project } => {
                // (Or one that was put away.)
                let Some(project) = self.work.any_project(&engine_id(project)) else {
                    return Begun::Done(None);
                };
                let project_id = project.id.clone();
                Begun::job(jobs::ask(engine, Request::RemoveProject { project_id }))
            }
            ProjectChange::MakeFolder { path } => {
                Begun::job(jobs::make_folder(path, self.machine.home.clone(), is_phone))
            }
            ProjectChange::LookForAgents {} if is_phone => Begun::no(ONLY_ON_THE_HOST),
            ProjectChange::LookForAgents {} => {
                self.looked_for_agents = None;
                self.look_for_agents(now);
                self.list_at.get_or_insert(now.steady);
                Begun::Done(None)
            }
            ProjectChange::Mute { project, muted } => {
                let Some(project) = known(project) else {
                    return Begun::no(NOT_OPEN);
                };
                let request = Request::MuteProject {
                    project_id: project.id.clone(),
                    is_muted: muted,
                };
                Begun::job(jobs::ask(engine, request))
            }
            ProjectChange::Archive { project } => {
                // (Asked once more after a line that broke, or archived there meanwhile.)
                let Some(project) = known(project) else {
                    return Begun::Done(None);
                };
                let project_id = project.id.clone();
                let archived = true;
                Begun::job(jobs::ask(
                    engine,
                    Request::ArchiveProject {
                        project_id,
                        archived,
                    },
                ))
            }
            // (Another machine's person does that there.)
            ProjectChange::Instruct { .. }
            | ProjectChange::Model { .. }
            | ProjectChange::Unarchive { .. }
            | ProjectChange::Icon { .. }
            | ProjectChange::NewCoordinator { .. }
            | ProjectChange::Folder { .. }
            | ProjectChange::Part { .. }
            | ProjectChange::AgentItem { .. }
            | ProjectChange::Disallow { .. }
            | ProjectChange::AgentsMay { .. }
            | ProjectChange::AgentChange { .. }
                if !is_phone =>
            {
                Begun::no(CANT)
            }
            ProjectChange::Unarchive { project } => {
                let Some(project) = self.work.any_project(&engine_id(project)) else {
                    return Begun::no(NOT_OPEN);
                };
                if !project.is_archived {
                    return Begun::Done(None);
                }
                let project_id = project.id.clone();
                let archived = false;
                Begun::job(jobs::ask(
                    engine,
                    Request::ArchiveProject {
                        project_id,
                        archived,
                    },
                ))
            }
            ProjectChange::Icon { project, icon } => self.set_up(project, Setup::Icon(icon)),
            ProjectChange::NewCoordinator { project, chat } => {
                let chat = ThreadId(engine_id(chat));
                self.set_up(project, Setup::NewCoordinator(chat))
            }
            ProjectChange::Folder {
                project,
                path,
                change: FolderChange::Add {},
            } => {
                let typed = self.typed(path, is_phone);
                self.set_up(project, Setup::AddFolder(typed))
            }
            ProjectChange::Folder {
                project,
                path,
                change,
            } => self.set_up(project, Setup::Folder(path, change)),
            ProjectChange::Part {
                project,
                part,
                change,
            } => self.set_up(project, Setup::Part(part, change)),
            ProjectChange::AgentItem { project, item, on } => {
                self.set_up(project, Setup::OfAgents(item, on))
            }
            ProjectChange::Disallow { project, rule } => {
                self.set_up(project, Setup::Disallow(rule))
            }
            ProjectChange::AgentsMay { project, may } => {
                let Some(project) = known(project) else {
                    return Begun::no(NOT_OPEN);
                };
                let Some(may) = AgentsMay::named(&may) else {
                    return Begun::no(ONLY_ON_THE_HOST);
                };
                let project = project.id.clone();
                Begun::job(async move {
                    let took = engine.set_agents_may(project, may).await;
                    took.err().map(|error| jobs::why(&error, jobs::CANT_DO))
                })
            }
            ProjectChange::AgentChange {
                project,
                change,
                is_undone,
            } => match known(project) {
                Some(project) => {
                    let project = project.id.clone();
                    Begun::job(jobs::set_undone(engine, project, change, is_undone))
                }
                None => Begun::no(NOT_OPEN),
            },
            ProjectChange::Instruct {
                project,
                text,
                before,
            } => match known(project) {
                Some(project) => {
                    let project = project.id.clone();
                    Begun::job(settings::instruct(engine, project, text, before))
                }
                None => Begun::no(NOT_OPEN),
            },
            ProjectChange::Model {
                project,
                option,
                value,
            } => {
                let Some(project) = known(project) else {
                    return Begun::no(NOT_OPEN);
                };
                let offered = self.models_of(project);
                let picked = settings::picked_model(project, &offered, &option, &value);
                let (seat, agent, model) = match picked {
                    Err(problem) => return Begun::Done(Some(problem)),
                    Ok(None) => return Begun::Done(None),
                    Ok(Some(picked)) => picked,
                };
                let project = project.id.clone();
                Begun::job(async move {
                    let took = engine.pick_model(project, seat, agent, model).await;
                    took.err().map(|_| jobs::CANT_DO.to_owned())
                })
            }
        }
    }
}

fn key_problem(why: &str) -> KeyAnswer {
    KeyAnswer {
        problem: Some(why.to_owned()),
        may_insist: None,
    }
}

/// The list of each project. It always answers: the next look waits for that.
async fn look_up<T, L>(
    projects: Vec<ProjectId>,
    list: impl Fn(ProjectId) -> L + Send + 'static,
) -> Looked<T>
where
    T: Send + 'static,
    L: Future<Output = Result<Vec<T>, ErrorBody>> + Send + 'static,
{
    let mut found = Vec::new();
    for project in projects {
        let look = tokio::spawn(list(project.clone()));
        let looked = tokio::time::timeout(LOOK_TIME, look).await;
        let list = looked.ok().and_then(Result::ok).and_then(Result::ok);
        found.push((project, list));
    }
    found
}

/// Whether a card in `chat`, as devices have it, is about `artifact`.
fn names(chat: &aere_wire::Chat, artifact: Id) -> bool {
    let id = artifact.to_string();
    let mut cards = chat.entries.iter().filter_map(|entry| entry.card.as_ref());
    cards.any(|card| {
        // Most say nothing of it.
        card.contains(&id)
            && serde_json::from_str::<Card>(card).is_ok_and(|card| match card.kind {
                CardKind::Artifact {
                    artifact: ArtifactCard { artifact: of, .. },
                } => of == Some(artifact),
                _ => false,
            })
    })
}

fn wire(work: &Work, chat: &mut LiveChat, home: &Path, now: Now) -> aere_wire::Chat {
    let project = work.project_of(&chat.thread);
    let asks = work.asks.of(&chat.thread.id);
    let is_unseen = work.is_unseen(&chat.thread.id);
    let folder = chat.thread.folder.as_ref();
    let folder = folder.map(|folder| folders::short(Path::new(folder), home));
    // The one outside projects that it goes on from with another agent, as long as that is there.
    let parent = chat.thread.parent.as_ref();
    let parent = parent.filter(|it| it.kind == ForkKind::Handoff && work.is_plain(&chat.thread));
    let earlier = parent.and_then(|it| work.threads.get(&it.thread_id));
    let earlier = earlier.filter(|it| work.is_plain(it));
    chat.goes_on_from(earlier);
    let mut wire = chat.wire(project, asks, is_unseen, now.unix.saturating_mul(1_000));
    wire.state.earlier = earlier.map(|it| wire_id(it.id.as_str()));
    wire.state.folder = folder;
    wire
}
