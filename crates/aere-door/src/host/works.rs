//! Agents of the person's other machines work on this one with `ssh`, each in a stream of its own. Whether that may be is one setting for all
//! of them ([`crate::Engine::work_here`]), asked again at each message, and no phone ever may. The `sshd` is the engine's: here its bytes
//! go through.

use std::collections::BTreeMap;

use aere_secure::Now;
use aere_wire::{BytesKind, BytesProblem, Event, Heard, WorkHere, WorkOpening, WorkRule};
use futures::FutureExt as _;

use super::{Done, Host, Out, Who};
use crate::pipe::{Line, Moved, Pipe};

/// The agents of one machine may have so many commands here at once.
const MAX_WORKS: usize = 24;

/// A stream, and the connection it is on.
type At = (u64, i64);

#[derive(Default)]
pub(super) struct Works {
    all: BTreeMap<At, Pipe>,
}

/// What came of [`crate::Engine::work`].
pub(crate) type Begun = Result<Box<dyn Line>, BytesProblem>;

impl Host {
    /// What this device hears of it. `None`: it is no machine that the person allowed here, or this one can't.
    pub(super) fn work_for(&self, device: &str) -> Option<WorkHere> {
        let is_machine = self.gate.is_vouched(device);
        is_machine.then(|| self.engine.work_here())?
    }

    pub(super) fn may_work(&self, device: &str) -> bool {
        self.gate.is_still_allowed(device)
            && (self.work_for(device)).is_some_and(|work| work.rule != WorkRule::Never)
    }

    pub(super) fn is_work(&self, at: At) -> bool {
        self.works.all.contains_key(&at)
    }

    pub(super) fn open_work(&mut self, at: At, what: &str) {
        let Some(opening) = aere_wire::read::<WorkOpening>(what.as_bytes()) else {
            return self.end_stream(at, BytesProblem::Refused);
        };
        let Some(Who::In(device, _)) = self.conns.get(&at.0).map(|one| &one.who) else {
            return;
        };
        let conns = self.conns_of(&device.clone());
        let its = self.works.all.keys().filter(|at| conns.contains(&at.0));
        if its.count() >= MAX_WORKS {
            return self.end_stream(at, BytesProblem::TooMany);
        }
        self.works.all.insert(at, Pipe::default());
        let begins = self.engine.work(opening);
        let begun = begins.map(move |begun| Done::WorkBegun(at, begun));
        self.out.push(Out::Start(begun.boxed()));
    }

    pub(super) fn work_begun(&mut self, at: At, begun: Begun, now: Now) {
        // (Its machine is gone, or the person took it back: what was begun ends with `begun`.)
        if let Some(pipe) = self.works.all.get_mut(&at) {
            match begun {
                Ok(line) => {
                    pipe.begin(line);
                    self.move_work(at);
                }
                Err(why) => {
                    self.works.all.remove(&at);
                    self.end_stream(at, why);
                }
            }
        }
        self.follow_streams(now);
    }

    pub(super) fn heard_work(&mut self, at: At, heard: Heard) {
        if matches!(heard, Heard::Ended(_)) {
            self.works.all.remove(&at);
        } else if let Some(pipe) = self.works.all.get_mut(&at) {
            pipe.hear(heard);
            self.move_work(at);
        }
    }

    pub(super) fn work_moved(&mut self, at: At, moved: Moved, now: Now) {
        if let (Some(pipe), Some(one)) = (self.works.all.get_mut(&at), self.conns.get_mut(&at.0)) {
            pipe.moved(moved, &mut one.desk, at.1);
            self.move_work(at);
        }
        self.follow_streams(now);
    }

    fn move_work(&mut self, at: At) {
        let (Some(pipe), Some(one)) = (self.works.all.get_mut(&at), self.conns.get_mut(&at.0))
        else {
            return;
        };
        for job in pipe.go_on(&mut one.desk, at.1) {
            let moved = job.map(move |moved| Done::WorkMoved(at, moved));
            self.out.push(Out::Move(moved.boxed()));
        }
        self.shells.use_desk(at.0);
    }

    /// The person may have said something else about it here.
    pub(super) fn work_changed(&mut self, now: Now) {
        let mut conns: Vec<_> = self.works.all.keys().map(|at| at.0).collect();
        conns.dedup();
        for conn in conns {
            let Some(one) = self.conns.get(&conn) else {
                continue;
            };
            let may = matches!(&one.who, Who::In(device, _) if self.may_work(device));
            if !may {
                self.end_works_on(conn);
            }
        }
        self.follow_streams(now);
        for (conn, state) in self.new_grants() {
            self.say(conn, Event::Grants { state });
        }
    }

    pub(super) fn end_works_of(&mut self, device: &str, now: Now) {
        for conn in self.conns_of(device) {
            self.end_works_on(conn);
        }
        self.follow_streams(now);
    }

    fn end_works_on(&mut self, conn: u64) {
        if let Some(one) = self.conns.get_mut(&conn) {
            one.desk.end_all(BytesKind::Ssh, BytesProblem::NotAllowed);
            self.shells.use_desk(conn);
        }
    }

    /// The connection is gone, with all that ran on it.
    pub(super) fn leave_works(&mut self, conn: u64) {
        self.works.all.retain(|at, _| at.0 != conn);
    }
}
