//! The agent's end of an `ssh` to another machine: its bytes go to the `sshd` there. Who may was asked before ([`crate::Door::work`]), and that
//! machine looks at its own rule again at every message.

use std::collections::HashMap;

use aere_wire::{BytesKind, BytesProblem, Heard, WorkHere, WorkOpening};
use futures::FutureExt as _;
use futures::future::BoxFuture;
use tokio::sync::oneshot;

use super::others::Others;
use crate::pipe::{Line, Moved, Pipe};

/// A machine that agents could work on.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkThere {
    /// Its key.
    pub id: String,
    /// What the person calls it here.
    pub name: String,
    /// What it called itself when the person let it in, if `name` is its own word and another one since.
    pub old_name: Option<String>,
    /// Another number than before: a person said yes to the connection once more, so that no yes from before counts.
    pub let_in: u64,
    /// There is a line to it, and it has said what it says.
    pub is_here: bool,
    /// What it says about them. `None`: not here, or it can't.
    pub work: Option<WorkHere>,
}

/// One `ssh`.
struct Work {
    /// As it was asked for. Nobody had it before.
    number: u64,
    pipe: Pipe,
    /// Hears of the first word from there.
    begun: Option<oneshot::Sender<Result<(), BytesProblem>>>,
}

/// By the machine, and the number on its link.
type Key = (String, i64);

/// What came of a job of [`Others::take_jobs`].
pub(crate) type WorkMoved = (Key, Moved);

#[derive(Default)]
pub(super) struct Works {
    all: HashMap<Key, Work>,
    jobs: Vec<BoxFuture<'static, WorkMoved>>,
    /// How often each machine was let in, or let this one in, since Aere opened.
    pub let_in: HashMap<String, u64>,
}

impl Others {
    /// An `ssh` to that machine begins. `begun` hears once an `sshd` there has spoken, or why there is none.
    pub fn work(
        &mut self,
        machine: &str,
        opening: &WorkOpening,
        (number, line): (u64, Box<dyn Line>),
        begun: oneshot::Sender<Result<(), BytesProblem>>,
    ) {
        let link = self.known.get_mut(machine).map(|one| &mut one.link);
        let is_shut = link.as_ref().is_some_and(|link| {
            let state = link.grants();
            state.is_some_and(|state| state.work.is_some() && !state.may_work())
        });
        let Some(stream) = link.and_then(|link| link.open_stream(BytesKind::Ssh, opening)) else {
            let why = match is_shut {
                true => BytesProblem::NotAllowed,
                false => BytesProblem::Lost,
            };
            begun.send(Err(why)).ok();
            return;
        };
        let mut pipe = Pipe::default();
        pipe.begin(line);
        // Before anything can be heard about it.
        let key = (machine.to_owned(), stream);
        let begun = Some(begun);
        let work = Work {
            number,
            pipe,
            begun,
        };
        self.works.all.insert(key.clone(), work);
        self.move_work(&key);
    }

    /// Nobody wants to hear more of it. What runs there ends.
    pub fn leave_work(&mut self, number: u64) {
        let all = self.works.all.iter();
        let mut its = all.filter(|(_, work)| work.number == number);
        if let Some(key) = its.next().map(|(key, _)| key.clone()) {
            let work = self.works.all.remove(&key);
            if let Some(begun) = work.and_then(|work| work.begun) {
                begun.send(Err(BytesProblem::Lost)).ok();
            }
            let (machine, stream) = key;
            self.one(&machine, |link| {
                link.with_streams(|desk| desk.end(stream, BytesProblem::Lost));
            });
        }
    }

    pub(super) fn is_work(&self, machine: &str, stream: i64) -> bool {
        // (Few at a time.)
        let mut all = self.works.all.keys();
        all.any(|(its, number)| its == machine && *number == stream)
    }

    pub(super) fn heard_work(&mut self, machine: &str, stream: i64, heard: Heard) {
        let key = (machine.to_owned(), stream);
        if let Heard::Ended(problem) = heard {
            if let Some(begun) = self.works.all.remove(&key).and_then(|work| work.begun) {
                begun.send(Err(problem.unwrap_or(BytesProblem::Lost))).ok();
            }
            return;
        }
        if let Some(work) = self.works.all.get_mut(&key) {
            if matches!(heard, Heard::Finished) && work.begun.is_some() {
                // Its `sshd` went without a word.
                let number = work.number;
                return self.leave_work(number);
            }
            if matches!(heard, Heard::Bytes(_))
                && let Some(begun) = work.begun.take()
            {
                begun.send(Ok(())).ok();
            }
            work.pipe.hear(heard);
            self.move_work(&key);
        }
    }

    pub fn work_moved(&mut self, (key, moved): WorkMoved) {
        let Some(mut work) = self.works.all.remove(&key) else {
            return;
        };
        let (machine, stream) = &key;
        if let Some(one) = self.known.get_mut(machine) {
            one.link
                .with_streams(|desk| work.pipe.moved(moved, desk, *stream));
        }
        self.works.all.insert(key.clone(), work);
        self.move_work(&key);
    }

    fn move_work(&mut self, key: &Key) {
        let (machine, stream) = key;
        if let (Some(work), Some(one)) = (self.works.all.get_mut(key), self.known.get_mut(machine))
        {
            let jobs = one.link.with_streams(|desk| work.pipe.go_on(desk, *stream));
            for job in jobs {
                let key = key.clone();
                self.works
                    .jobs
                    .push(job.map(move |moved| (key, moved)).boxed());
            }
        }
        self.one(machine, |_| {});
    }

    pub fn take_jobs(&mut self) -> Vec<BoxFuture<'static, WorkMoved>> {
        std::mem::take(&mut self.works.jobs)
    }

    /// Those that agents could work on. `name`: what each device calls itself, and what it was called
    /// when it was let in, if that was something else.
    pub fn works<'a>(
        &self,
        name: impl Fn(&str) -> Option<(&'a str, Option<&'a str>)>,
    ) -> Vec<WorkThere> {
        let one = |place: &super::others::Place| {
            let link = self.known.get(&place.id).map(|one| &one.link);
            let state = link
                .filter(|link| link.is_on())
                .and_then(|link| link.grants());
            // One that took this machine out: no yes from before is one for the day it lets it in again.
            if self.is_turned_away(&place.id) {
                return None;
            }
            let own = place.over_ssh.as_ref().map(|it| {
                let old = it.first_name.as_deref().filter(|old| *old != it.name);
                (it.name.as_str(), old)
            });
            let given = place.name.as_deref().map(|name| (name, None));
            let (name, old_name) = given.or_else(|| name(&place.id)).or(own)?;
            Some(WorkThere {
                id: place.id.clone(),
                name: name.to_owned(),
                old_name: old_name.map(str::to_owned),
                let_in: self.works.let_in.get(&place.id).copied().unwrap_or(0),
                is_here: state.is_some(),
                work: state.and_then(|state| state.work.clone()),
            })
        };
        self.places.iter().filter_map(one).collect()
    }
}
