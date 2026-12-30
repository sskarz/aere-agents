//! This machine's terminals, for the devices that may use one. The shells themselves are the engine's ([`Shells`]): here is who looks at
//! which, how far each of them has read, and who uses it. The one who used it last has the size of its window; the others draw it as it is.
//!
//! Whether the device may is asked again at each message ([`aere_wire::Desk::hear_opener`]).

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use aere_secure::Now;
use aere_wire::{
    BytesKind, BytesMessage, BytesProblem, Desk, Event, Heard, Id, Terminal, TerminalOpening,
    TerminalSize, TerminalWord,
};
use futures::FutureExt as _;
use loft_protocol::{ProjectId, ThreadId};

use super::{Conn, Done, Host, Out, Who};
use crate::chat::{engine_id, wire_id};
use crate::engine::{NewShell, Read, Shell, ShellChange};

/// Which program is in front changes when something is typed, and that shows in what is written. It is looked at then, this much later.
const NAME_PAUSE: Duration = Duration::from_secs(1);
/// Whoever is too slow for the last that a shell wrote doesn't keep it.
const LAST_TIME: Duration = Duration::from_secs(30);

/// A stream, and the connection it is on.
type At = (u64, i64);

#[derive(Default)]
pub(super) struct Rooms {
    rooms: BTreeMap<Id, Room>,
    /// Those whose terminal is just being opened.
    opening: BTreeMap<At, Opening>,
    look_at: Option<Instant>,
    /// The connections whose desk was used: it may have something to say.
    used: BTreeSet<u64>,
}

/// A terminal that a device looks at.
struct Room {
    viewers: Vec<Viewer>,
    /// The one it is used from. `None`: from this machine.
    user: Option<At>,
    size: (u16, u16),
    /// Its shell ended with this, and some haven't got all it wrote yet. Until when they may have it.
    end: Option<(Option<i32>, Instant)>,
}

struct Viewer {
    at: At,
    /// It was sent everything up to here.
    place: u64,
    typed: VecDeque<Vec<u8>>,
    /// Something is on its way into the terminal.
    is_typing: bool,
    /// Its device may use none any more: what isn't in yet doesn't count.
    is_over: Arc<AtomicBool>,
}

struct Opening {
    what: TerminalOpening,
    /// What it said meanwhile.
    typed: VecDeque<Vec<u8>>,
    is_closed: bool,
    is_finished: bool,
}

impl Room {
    fn new(size: (u16, u16)) -> Self {
        Self {
            viewers: Vec::new(),
            user: None,
            size,
            end: None,
        }
    }

    fn viewer(&mut self, at: At) -> Option<&mut Viewer> {
        self.viewers.iter_mut().find(|viewer| viewer.at == at)
    }
}

impl Rooms {
    pub(super) fn use_desk(&mut self, conn: u64) {
        self.used.insert(conn);
    }

    pub(super) fn deadline(&self) -> Option<Instant> {
        let ends = self.rooms.values().filter_map(|room| room.end);
        ends.map(|(_, until)| until).chain(self.look_at).min()
    }

    fn of(&self, at: At) -> Option<Id> {
        let mut rooms = self.rooms.iter();
        let is = |room: &Room| room.viewers.iter().any(|viewer| viewer.at == at);
        rooms.find(|(_, room)| is(room)).map(|(id, _)| *id)
    }
}

/// What came of [`crate::Shells::open`].
pub(crate) struct Opened {
    at: At,
    device: String,
    result: Result<(), BytesProblem>,
}

fn size_of((columns, rows): (u16, u16)) -> TerminalSize {
    TerminalSize::new(columns, rows)
}

fn as_place(place: u64) -> i64 {
    i64::try_from(place).unwrap_or(i64::MAX)
}

fn row(shell: Shell) -> Terminal {
    #[expect(clippy::cast_precision_loss, reason = "a time")]
    let began = shell.began_ms as f64 / 1_000.0;
    Terminal {
        id: shell.id,
        name: shell.name,
        folder: shell.folder,
        chat: shell.chat.map(|chat| wire_id(chat.as_str())),
        project: shell.project.map(|project| wire_id(project.as_str())),
        began,
        is_busy: shell.is_busy,
    }
}

impl Host {
    /// Whether this device has one open on its screen.
    pub fn uses_terminal(&self, device: &str) -> bool {
        let conns = self.conns_of(device);
        let is = |at: At| conns.contains(&at.0);
        let mut viewers = self.shells.rooms.values().flat_map(|room| &room.viewers);
        viewers.any(|viewer| is(viewer.at))
    }

    // The list

    /// To whoever may have one, when it is another list than the last. One that may no more hears of none.
    pub(super) fn say_shells(&mut self) {
        let may = |one: &Conn| match &one.who {
            Who::In(device, _) => self.gate.grants(device).terminal,
            _ => false,
        };
        let conns: Vec<_> = self.conns.iter().map(|(id, one)| (*id, may(one))).collect();
        if !conns.iter().any(|(_, may)| *may) {
            self.shells.look_at = None;
            if conns.iter().all(|(id, _)| self.conns[id].shells.is_none()) {
                return;
            }
        }
        let all: Vec<_> = self.engine.shells().all().into_iter().map(row).collect();
        for (conn, may) in conns {
            let Some(one) = self.conns.get_mut(&conn) else {
                continue;
            };
            let terminals = if may { all.clone() } else { Vec::new() };
            if !may && one.shells.is_none() || one.shells.as_ref() == Some(&terminals) {
                continue;
            }
            one.shells = Some(terminals.clone());
            self.say(conn, Event::Terminals { terminals });
        }
    }

    // What a device says

    pub(super) fn hear_stream(
        &mut self,
        conn: u64,
        device: &str,
        (stream, message): (i64, BytesMessage),
        now: Now,
    ) {
        let kind = match &message {
            BytesMessage::Open { kind, .. } => BytesKind::named(kind),
            _ if self.is_work((conn, stream)) => Some(BytesKind::Ssh),
            _ => Some(BytesKind::Terminal),
        };
        let kind = kind.filter(|kind| self.may_open(device, *kind));
        let may = |asked| kind == Some(asked);
        if let Some(one) = self.conns.get_mut(&conn) {
            one.desk.hear_opener(stream, message, may);
        }
        self.shells.used.insert(conn);
        self.follow_streams(now);
    }

    /// Whether this device may have a stream of that kind here now. Each kind has a leave of its own.
    fn may_open(&self, device: &str, kind: BytesKind) -> bool {
        match kind {
            BytesKind::Terminal => self.gate.grants(device).terminal,
            // Not to be had here yet.
            BytesKind::Screen => false,
            BytesKind::Ssh => self.may_work(device),
        }
    }

    /// Whatever the desks have to say and have heard, until there is nothing left.
    pub(super) fn follow_streams(&mut self, now: Now) {
        while let Some(conn) = self.shells.used.pop_first() {
            let Some(one) = self.conns.get_mut(&conn) else {
                continue;
            };
            let (said, heard) = (one.desk.said(), one.desk.heard());
            for (stream, message) in said {
                self.say(conn, Event::Stream { stream, message });
            }
            for (stream, heard) in heard {
                self.heard_on((conn, stream), heard, now);
            }
        }
    }

    fn heard_on(&mut self, at: At, heard: Heard, now: Now) {
        if let Heard::Opened { kind, what } = heard {
            return match kind {
                BytesKind::Terminal => match aere_wire::read(what.as_bytes()) {
                    Some(what) => self.open_shell(at, what, now),
                    None => self.end_stream(at, BytesProblem::Refused),
                },
                BytesKind::Ssh => self.open_work(at, &what),
                BytesKind::Screen => self.end_stream(at, BytesProblem::Refused),
            };
        }
        if self.is_work(at) {
            return self.heard_work(at, heard);
        }
        if let Some(opening) = self.shells.opening.get_mut(&at) {
            match heard {
                Heard::Bytes(bytes) => opening.typed.push_back(bytes.0),
                Heard::Word(word) => match aere_wire::read::<TerminalWord>(word.as_bytes()) {
                    Some(TerminalWord::Size { size }) => opening.what.size = size,
                    Some(TerminalWord::Close {}) => opening.is_closed = true,
                    _ => {}
                },
                Heard::Finished => opening.is_finished = true,
                Heard::Ended(_) => {
                    self.shells.opening.remove(&at);
                }
                Heard::Opened { .. } | Heard::Room => {}
            }
            return;
        }
        let Some(id) = self.shells.of(at) else {
            return;
        };
        match heard {
            Heard::Opened { .. } => {}
            Heard::Bytes(bytes) => {
                let viewer = self.shells.rooms.get_mut(&id);
                if let Some(viewer) = viewer.and_then(|room| room.viewer(at)) {
                    viewer.typed.push_back(bytes.0);
                }
                self.type_next(id, at);
            }
            Heard::Word(word) => match aere_wire::read::<TerminalWord>(word.as_bytes()) {
                Some(TerminalWord::Size { size }) => self.use_shell(id, at, Some(size.bounded())),
                Some(TerminalWord::Close {}) => {
                    self.engine.shells().close(id);
                    self.shells_changed(now);
                }
                _ => {}
            },
            Heard::Room => self.send_shell(id, now),
            Heard::Finished => self.desk(at, |desk, stream| desk.finish(stream)),
            Heard::Ended(_) => self.leave_shell(id, at, now),
        }
    }

    fn desk(&mut self, (conn, stream): At, act: impl FnOnce(&mut Desk, i64)) {
        if let Some(one) = self.conns.get_mut(&conn) {
            act(&mut one.desk, stream);
            self.shells.used.insert(conn);
        }
    }

    pub(super) fn end_stream(&mut self, at: At, why: BytesProblem) {
        self.desk(at, |desk, stream| desk.end(stream, why));
    }

    fn tell_shell(&mut self, at: At, word: &TerminalWord) {
        self.desk(at, |desk, stream| desk.say(stream, word));
    }

    // Opening

    fn open_shell(&mut self, at: At, what: TerminalOpening, now: Now) {
        let id = what.terminal;
        let is_there = |shell: &Shell| shell.id == id;
        if self.shells.rooms.contains_key(&id) || self.engine.shells().all().iter().any(is_there) {
            return self.look_at_shell(at, &what, now);
        }
        if what.is_known {
            return self.end_stream(at, BytesProblem::NothingThere);
        }
        let Some(Who::In(device, _)) = self.conns.get(&at.0).map(|one| &one.who) else {
            return;
        };
        let device = device.clone();
        let new = NewShell {
            id,
            owner: device.clone(),
            chat: what.chat.map(|chat| ThreadId(engine_id(chat))),
            project: what.project.map(|project| ProjectId(engine_id(project))),
            size: what.size.bounded(),
        };
        let opening = Opening {
            what,
            typed: VecDeque::new(),
            is_closed: false,
            is_finished: false,
        };
        self.shells.opening.insert(at, opening);
        // On its own: a shell that was begun is there, and has to be known.
        let job = tokio::spawn(self.engine.shells().open(new));
        let opened = job.map(move |result| {
            let result = result.unwrap_or(Err(BytesProblem::Refused));
            Done::Shell(Opened { at, device, result })
        });
        self.out.push(Out::Start(opened.boxed()));
    }

    pub(super) fn shell_opened(&mut self, opened: Opened, now: Now) {
        let Opened { at, device, result } = opened;
        let opening = self.shells.opening.remove(&at);
        let may = self.gate.grants(&device).terminal;
        if result.is_ok() && !may {
            // The person took it back meanwhile.
            self.engine.shells().close_all_of(Some(&device));
        }
        // (Without its line: the terminal is there when it comes back and asks for it again.)
        if let Some(opening) = opening {
            let id = opening.what.terminal;
            match result {
                _ if !may => self.end_stream(at, BytesProblem::NotAllowed),
                Err(why) => self.end_stream(at, why),
                Ok(()) => {
                    self.look_at_shell(at, &opening.what, now);
                    let viewer = self.shells.rooms.get_mut(&id);
                    if let Some(viewer) = viewer.and_then(|room| room.viewer(at)) {
                        viewer.typed = opening.typed;
                    }
                    self.type_next(id, at);
                    if opening.is_finished {
                        self.desk(at, |desk, stream| desk.finish(stream));
                    }
                    if opening.is_closed {
                        self.engine.shells().close(id);
                    }
                }
            }
        }
        self.shells_changed(now);
        self.follow_streams(now);
    }

    fn look_at_shell(&mut self, at: At, what: &TerminalOpening, now: Now) {
        let id = what.terminal;
        let have = what.have.and_then(|have| u64::try_from(have).ok());
        let Some(beginning) = self.engine.shells().beginning(id, have) else {
            return self.end_stream(at, BytesProblem::NothingThere);
        };
        let from = TerminalWord::From {
            place: as_place(beginning.place),
            modes: beginning.modes,
            live: as_place(beginning.end),
        };
        self.tell_shell(at, &from);
        let size = what.size.bounded();
        let room = self.shells.rooms.entry(id);
        let room = room.or_insert_with(|| {
            let shells = self.engine.shells().all();
            let known = shells.iter().find(|shell| shell.id == id);
            Room::new(known.map_or(size, |shell| shell.size))
        });
        room.viewers.push(Viewer {
            at,
            place: beginning.place,
            typed: VecDeque::new(),
            is_typing: false,
            is_over: Arc::default(),
        });
        self.use_shell(id, at, Some(size));
        if beginning.is_cut {
            self.engine.shells().redraw(id);
        }
        self.has_used(at, now);
        self.send_shell(id, now);
    }

    /// For the page that says when a device used one last.
    fn has_used(&mut self, (conn, _): At, now: Now) {
        if let Some(Who::In(device, _)) = self.conns.get(&conn).map(|one| &one.who) {
            self.gate.has_used(device, now.unix);
            self.out.push(Out::Save);
        }
    }

    // Using

    /// `size`: of its window. `None`: it hasn't said it anew, and does once it hears that it is the one.
    fn use_shell(&mut self, id: Id, at: At, size: Option<(u16, u16)>) {
        let Some(room) = self.shells.rooms.get_mut(&id) else {
            return;
        };
        let was_here = room.user.is_none();
        if room.user != Some(at) {
            let before = room.user.replace(at);
            // (A new one takes itself for that from the start.)
            let is_said = before.is_some() || room.viewers.len() > 1;
            if let Some(before) = before {
                self.tell_shell(before, &TerminalWord::InUse { is_in_use: false });
            }
            if is_said {
                self.tell_shell(at, &TerminalWord::InUse { is_in_use: true });
            }
        }
        let Some(room) = self.shells.rooms.get_mut(&id) else {
            return;
        };
        let size = size.unwrap_or(room.size);
        if room.size == size && !was_here {
            return;
        }
        let is_new = std::mem::replace(&mut room.size, size) != size;
        self.engine.shells().use_at(id, size);
        if is_new {
            self.say_size(id, Some(at));
        }
    }

    /// `but`: whose size it is.
    fn say_size(&mut self, id: Id, but: Option<At>) {
        let Some(room) = self.shells.rooms.get(&id) else {
            return;
        };
        let size = size_of(room.size);
        let others = room.viewers.iter().map(|viewer| viewer.at);
        for other in others.filter(|at| Some(*at) != but).collect::<Vec<_>>() {
            self.tell_shell(other, &TerminalWord::Size { size });
        }
    }

    /// What was typed goes in one after the other, and counts as taken once it is in: whoever pastes a book waits for the program.
    fn type_next(&mut self, id: Id, at: At) {
        let room = self.shells.rooms.get_mut(&id);
        let Some(viewer) = room.and_then(|room| room.viewer(at)) else {
            return;
        };
        if viewer.is_typing || viewer.typed.is_empty() {
            return;
        }
        viewer.is_typing = true;
        let bytes = viewer.typed.drain(..).flatten().collect::<Vec<_>>();
        let count = bytes.len();
        let is_over = viewer.is_over.clone();
        let typed = self.engine.shells().type_in(id, bytes, is_over);
        let typed = typed.map(move |()| Done::Typed(id, at, count));
        self.out.push(Out::Start(typed.boxed()));
    }

    pub(super) fn has_typed(&mut self, id: Id, at: At, count: usize, now: Now) {
        self.desk(at, |desk, stream| desk.took(stream, count));
        let room = self.shells.rooms.get_mut(&id);
        if let Some(viewer) = room.and_then(|room| room.viewer(at)) {
            viewer.is_typing = false;
            self.type_next(id, at);
        }
        self.follow_streams(now);
    }

    // What it writes

    /// Whoever looks at it gets what is new, as far as there is room on its line.
    fn send_shell(&mut self, id: Id, now: Now) {
        let shells = self.engine.shells();
        let Some(room) = self.shells.rooms.get_mut(&id) else {
            return;
        };
        let end = room.end;
        let mut done = Vec::new();
        for viewer in &mut room.viewers {
            let (conn, stream) = viewer.at;
            let Some(one) = self.conns.get_mut(&conn) else {
                continue;
            };
            self.shells.used.insert(conn);
            while one.desk.has_room(stream) {
                match shells.read(id, viewer.place, Desk::MAX_PIECE) {
                    Read::Bytes(bytes) if bytes.is_empty() => {
                        if let Some((code, _)) = end {
                            done.push((viewer.at, code));
                        }
                        break;
                    }
                    Read::Bytes(bytes) => {
                        viewer.place += bytes.len() as u64;
                        one.desk.send(stream, &bytes);
                    }
                    Read::Behind => {
                        let Some(beginning) = shells.beginning(id, None) else {
                            done.push((viewer.at, None));
                            break;
                        };
                        viewer.place = beginning.place;
                        let from = TerminalWord::From {
                            place: as_place(beginning.place),
                            modes: beginning.modes,
                            live: as_place(beginning.end),
                        };
                        one.desk.say(stream, &from);
                    }
                    Read::Gone => {
                        done.push((viewer.at, end.and_then(|(code, _)| code)));
                        break;
                    }
                }
            }
        }
        for (at, code) in done {
            self.tell_shell(at, &TerminalWord::Ended { code });
            self.desk(at, |desk, stream| desk.finish(stream));
            self.leave_shell(id, at, now);
        }
    }

    pub(super) fn shell_changed(&mut self, id: Id, change: ShellChange, now: Now) {
        let Some(room) = self.shells.rooms.get_mut(&id) else {
            return;
        };
        match change {
            ShellChange::Wrote => {
                self.shells.look_at.get_or_insert(now.steady + NAME_PAUSE);
            }
            ShellChange::UsedHere(size) => {
                let before = room.user.take();
                let is_new = std::mem::replace(&mut room.size, size) != size;
                if let Some(before) = before {
                    self.tell_shell(before, &TerminalWord::InUse { is_in_use: false });
                }
                if is_new {
                    self.say_size(id, None);
                }
            }
            ShellChange::Ended(code) => {
                room.end = Some((code, now.steady + LAST_TIME));
                self.say_shells();
            }
        }
        self.send_shell(id, now);
        self.follow_streams(now);
    }

    /// There may be others, or some are gone.
    pub(super) fn shells_changed(&mut self, now: Now) {
        self.say_shells();
        if self.shells.rooms.is_empty() {
            return;
        }
        let all = self.engine.shells().all();
        let is_there = |id: &Id| all.iter().any(|shell| shell.id == *id);
        let rooms = self.shells.rooms.keys().copied();
        for id in rooms.filter(|id| !is_there(id)).collect::<Vec<_>>() {
            self.send_shell(id, now);
        }
        self.follow_streams(now);
    }

    /// Some of what changed was missed.
    pub(super) fn look_at_shells(&mut self, now: Now) {
        self.shells_changed(now);
        for id in self.shells.rooms.keys().copied().collect::<Vec<_>>() {
            self.shell_changed(id, ShellChange::Wrote, now);
        }
    }

    pub(super) fn tick_shells(&mut self, now: Now) {
        if self.shells.look_at.is_some_and(|at| now.steady >= at) {
            self.shells.look_at = None;
            self.say_shells();
        }
        let is_late = |room: &Room| room.end.is_some_and(|(_, until)| now.steady >= until);
        let rooms = self.shells.rooms.iter();
        let late = rooms.filter(|(_, room)| is_late(room)).map(|(id, _)| *id);
        for id in late.collect::<Vec<_>>() {
            let room = self.shells.rooms.remove(&id);
            self.engine.shells().leave(id);
            for viewer in room.into_iter().flat_map(|room| room.viewers) {
                self.end_stream(viewer.at, BytesProblem::NothingThere);
            }
        }
        self.follow_streams(now);
    }

    /// Something else is called differently now, maybe: looked at soon, once for all that happens until then.
    pub(super) fn shells_may_differ(&mut self, now: Now) {
        self.shells.look_at.get_or_insert(now.steady + NAME_PAUSE);
    }

    // The end

    fn leave_shell(&mut self, id: Id, at: At, now: Now) {
        let Some(room) = self.shells.rooms.get_mut(&id) else {
            return;
        };
        room.viewers.retain(|viewer| viewer.at != at);
        if room.viewers.is_empty() {
            self.shells.rooms.remove(&id);
            self.engine.shells().leave(id);
        } else if room.user == Some(at)
            && let Some(next) = room.viewers.last()
        {
            let next = next.at;
            self.use_shell(id, next, None);
        }
        self.has_used(at, now);
    }

    /// The connection is gone, with all that was open on it.
    pub(super) fn leave_shells(&mut self, conn: u64, now: Now) {
        self.shells.opening.retain(|at, _| at.0 != conn);
        let rooms = self.shells.rooms.iter();
        let seen: Vec<_> = rooms
            .flat_map(|(id, room)| room.viewers.iter().map(|viewer| (*id, viewer.at)))
            .filter(|(_, at)| at.0 == conn)
            .collect();
        for (id, at) in seen {
            self.leave_shell(id, at, now);
        }
    }

    /// It may use none any more: what it has open ends at once, and so do the terminals that it opened.
    pub(super) fn end_shells_of(&mut self, device: &str, why: BytesProblem, now: Now) {
        self.engine.shells().close_all_of(Some(device));
        let conns = self.conns_of(device);
        for viewer in self.shells.rooms.values().flat_map(|room| &room.viewers) {
            if conns.contains(&viewer.at.0) {
                viewer.is_over.store(true, Ordering::SeqCst);
            }
        }
        for conn in conns {
            if let Some(one) = self.conns.get_mut(&conn) {
                one.desk.end_all(BytesKind::Terminal, why);
                self.shells.used.insert(conn);
            }
        }
        self.follow_streams(now);
        self.shells_changed(now);
    }
}
