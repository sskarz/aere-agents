//! A host with devices around it, and no socket and no clock: every step is taken by the test.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use aere_secure::{DeviceHandshake, DeviceStep, Gate, Identity, Now, Way};
use aere_wire::{DeviceKind, Event, Greeting, Numbered, Refusal, Request as Asked};

use futures::future::{BoxFuture, poll_immediate};
use tokio::task::unconstrained;

use super::fake::Fake;
use crate::host::{Done, Host, Machine, Out};

/// What it comes to without waiting for anything else, whatever else this test did already.
pub async fn now<T>(it: impl Future<Output = T> + Unpin) -> Option<T> {
    poll_immediate(unconstrained(it)).await
}

pub struct Room {
    pub host: Host,
    pub engine: Arc<Fake>,
    pub now: Now,
    pub home: PathBuf,
    follows: bool,
    /// What each connection was sent and the test didn't look at yet.
    sent: HashMap<u64, Vec<Vec<u8>>>,
    pub ended: Vec<u64>,
    conns: u64,
    direct: HashSet<u64>,
    /// Whether the engine takes its time: then what it is asked waits for [`Room::go_on`].
    pub is_slow: bool,
    pub waits: Vec<BoxFuture<'static, Done>>,
    /// What waits for a program.
    moves: Vec<BoxFuture<'static, Done>>,
    /// What a direct line says when it is asked whether it is this device's.
    pub is_its_line: bool,
    pub identity: Arc<Identity>,
    /// What the host wants done with the machines that this one opens.
    pub for_others: Vec<Out>,
    _folder: tempfile::TempDir,
}

/// The other side: what a phone keeps of itself.
pub struct Phone {
    pub identity: Arc<Identity>,
    pub kind: DeviceKind,
}

const LINE: &str = "a line";

/// Somebody pressed Connect there.
pub fn directly() -> Way {
    Way::Direct {
        binding: LINE.into(),
        is_to_connect: true,
        own_machine: None,
    }
}

impl Phone {
    pub fn new(kind: DeviceKind) -> Self {
        let identity = Arc::new(Identity::new());
        Self { identity, kind }
    }
}

impl Room {
    pub fn new() -> Self {
        let folder = tempfile::tempdir().expect("a folder");
        let home = folder.path().join("home");
        std::fs::create_dir_all(home.join("code/app/.git")).expect("a project's folder");
        std::fs::create_dir_all(home.join("code/other")).expect("another");
        let engine = Fake::new(&home);
        let machine = Machine {
            app: "0.0.0".into(),
            kind: "linux".into(),
            home: home.clone(),
            received: folder.path().join("received"),
        };
        let identity = Arc::new(Identity::new());
        let gate = Gate::new(identity.clone(), "Workshop", Vec::new(), false);
        Self {
            host: Host::new(machine, engine.clone(), gate),
            engine,
            now: Now {
                steady: Instant::now(),
                unix: 1_798_300_800,
            },
            home,
            follows: false,
            sent: HashMap::new(),
            ended: Vec::new(),
            conns: 0,
            direct: HashSet::new(),
            is_slow: false,
            waits: Vec::new(),
            moves: Vec::new(),
            is_its_line: true,
            identity,
            for_others: Vec::new(),
            _folder: folder,
        }
    }

    /// Does everything there is to do now, one thing after the other.
    pub async fn settle(&mut self) {
        loop {
            let mut is_quiet = true;
            for out in self.host.take_out(self.now) {
                is_quiet = false;
                match out {
                    Out::Send { conn, line } => self.sent.entry(conn).or_default().push(line),
                    Out::Welcome { conn, .. } => self.host.is_now(conn, self.is_its_line, self.now),
                    Out::End { conn } => self.ended.push(conn),
                    Out::Save | Out::Show => {}
                    Out::Start(job) if self.is_slow => self.waits.push(job),
                    Out::Start(job) => {
                        let done = job.await;
                        self.tell_changes();
                        self.host.done(done, self.now);
                    }
                    Out::Move(job) => self.moves.push(job),
                    Out::Follow(follows) => self.follows = follows,
                    Out::Asked { .. } => {}
                    Out::PortOpen { .. }
                    | Out::PortWrite { .. }
                    | Out::PortCredit { .. }
                    | Out::PortShut { .. }
                    | Out::PortGone { .. } => {}
                    out @ (Out::Next(_) | Out::Mutual { .. }) => self.for_others.push(out),
                }
            }
            is_quiet &= !self.tell_changes();
            for mut job in std::mem::take(&mut self.moves) {
                match now(&mut job).await {
                    Some(done) => {
                        is_quiet = false;
                        self.host.done(done, self.now);
                    }
                    None => self.moves.push(job),
                }
            }
            if is_quiet {
                return;
            }
        }
    }

    /// The engine does what waited, in the order it came.
    pub async fn go_on(&mut self) {
        self.is_slow = false;
        for job in std::mem::take(&mut self.waits) {
            let done = job.await;
            self.tell_changes();
            self.host.done(done, self.now);
        }
        self.settle().await;
    }

    /// The engine does what waited, the last first: `between` happens to it after that one.
    pub async fn go_on_backwards(&mut self, between: impl FnOnce(&mut super::fake::State)) {
        self.is_slow = false;
        let mut between = Some(between);
        for job in std::mem::take(&mut self.waits).into_iter().rev() {
            let done = job.await;
            self.host.done(done, self.now);
            if let Some(between) = between.take() {
                between(&mut self.engine.state());
            }
        }
        self.settle().await;
    }

    /// Whether there were any.
    fn tell_changes(&mut self) -> bool {
        let mut changes = std::mem::take(&mut self.engine.state().changes);
        changes.append(&mut self.engine.terminals().state().changes);
        let mut has_told = false;
        for change in changes.into_iter().filter(|_| self.follows) {
            has_told = true;
            self.host.changed(change, self.now);
        }
        has_told
    }

    pub fn follows(&self) -> bool {
        self.follows
    }

    pub async fn wait(&mut self, time: Duration) {
        self.now.steady += time;
        self.now.unix += time.as_secs() as i64;
        self.host.tick(self.now);
        self.settle().await;
    }

    pub fn open(&mut self, way: Way) -> u64 {
        self.conns += 1;
        if matches!(way, Way::Direct { .. }) {
            self.direct.insert(self.conns);
        }
        self.host.open(self.conns, way, self.now);
        self.conns
    }

    pub async fn line(&mut self, conn: u64, line: &[u8]) {
        self.host.heard(conn, line, None, self.now);
        self.settle().await;
    }

    pub fn lines(&mut self, conn: u64) -> Vec<Vec<u8>> {
        self.sent.remove(&conn).unwrap_or_default()
    }

    /// Greets until it is in, asked about, or refused.
    pub async fn greet(&mut self, conn: u64, phone: &Phone) -> Result<Option<String>, Refusal> {
        let identity = phone.identity.clone();
        let line = self.direct.contains(&conn).then(|| LINE.to_owned());
        let mut device = DeviceHandshake::new(identity, "Phone", phone.kind, None, line);
        let mut next = vec![device.hello()];
        while let Some(greeting) = next.pop() {
            self.line(conn, &aere_wire::line(&greeting)).await;
            for line in self.lines(conn) {
                let Some(greeting) = aere_wire::read::<Greeting>(&line) else {
                    // The first events come right behind.
                    self.sent.entry(conn).or_default().push(line);
                    continue;
                };
                match device.receive(&greeting) {
                    DeviceStep::Send(greeting) => next.push(greeting),
                    DeviceStep::ShowCode(code) => return Ok(Some(code)),
                    DeviceStep::Refused(why) => return Err(why),
                    DeviceStep::Welcome { .. } => {}
                    DeviceStep::OtherHost { .. } => panic!("it is the only one"),
                }
            }
        }
        Ok(None)
    }

    /// Asked about and allowed, or let in as one that is known.
    pub async fn come_in(&mut self, phone: &Phone) -> u64 {
        self.host.share(true, self.now);
        self.come_in_by(Way::Ssh, phone).await
    }

    pub async fn come_in_by(&mut self, way: Way, phone: &Phone) -> u64 {
        let conn = self.open(way);
        if let Some(code) = self.greet(conn, phone).await.expect("not refused") {
            assert!(self.host.answer(true, &code, self.now));
            self.settle().await;
        }
        conn
    }

    /// A phone that is in, and heard all there is to hear at first.
    pub async fn phone(&mut self) -> u64 {
        let conn = self.come_in(&Phone::new(DeviceKind::Phone)).await;
        self.wait(Duration::from_secs(1)).await;
        self.lines(conn);
        conn
    }

    pub fn events(&mut self, conn: u64) -> Vec<Event> {
        let lines = self.lines(conn);
        let events = lines
            .iter()
            .filter_map(|line| aere_wire::read::<Numbered>(line));
        events.filter_map(|one| one.event).collect()
    }

    pub async fn ask(&mut self, conn: u64, asked: &Asked) -> Vec<Event> {
        self.line(conn, &aere_wire::line(asked)).await;
        self.wait(Duration::from_millis(300)).await;
        self.events(conn)
    }

    /// What came of a press: `None` done, or why not.
    pub async fn press(&mut self, conn: u64, asked: &Asked) -> Option<String> {
        let events = self.ask(conn, asked).await;
        let mut done = events.into_iter().filter_map(|event| match event {
            Event::Done { id, problem } if Some(id.as_str()) == asked.press() => Some(problem),
            _ => None,
        });
        let answer = done.next().expect("an answer");
        assert!(done.next().is_none(), "one answer");
        answer
    }
}
