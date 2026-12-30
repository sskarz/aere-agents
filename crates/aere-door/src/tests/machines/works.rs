//! An agent's `ssh` from the first of the two machines to the second. A test is the `ssh`, and the `sshd` there.

use std::pin::pin;

use aere_wire::{
    BytesKind, BytesProblem, Desk, Event, Heard, Request as Asked, WorkHere, WorkOpening, WorkRule,
};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _, DuplexStream};
use tokio::sync::oneshot;

use super::super::room::{Phone, now};
use super::*;
use crate::engine::Change;

type Begun = oneshot::Receiver<Result<(), BytesProblem>>;

fn work(rule: WorkRule) -> Option<WorkHere> {
    let user = "sam".to_owned();
    Some(WorkHere { rule, user })
}

fn opening(key: &str) -> WorkOpening {
    WorkOpening {
        key: key.to_owned(),
    }
}

impl Two {
    async fn that_works(rule: WorkRule) -> Self {
        let mut two = Self::connected().await;
        two.set_work(work(rule)).await;
        two
    }

    /// The person at the second one says it there.
    async fn set_work(&mut self, work: Option<WorkHere>) {
        {
            let mut state = self.all[1].room.engine.state();
            state.work = work;
            state.changes.push_back(Change::Work);
        }
        self.settle().await;
    }

    async fn ssh(&mut self, number: u64) -> (DuplexStream, Begun) {
        let there = self.id(1);
        let (ours, theirs) = tokio::io::duplex(Desk::MAX_PIECE);
        let (begun, has_begun) = oneshot::channel();
        let line = (number, Box::new(theirs) as Box<dyn crate::Line>);
        let what = opening(&format!("key {number}"));
        self.all[0].others.work(&there, &what, line, begun);
        self.settle().await;
        (ours, has_begun)
    }

    /// The last that came there.
    fn sshd(&mut self) -> (String, DuplexStream) {
        let mut state = self.all[1].room.engine.state();
        state.works.pop().expect("one came")
    }

    async fn talking(&mut self, number: u64) -> (DuplexStream, DuplexStream) {
        let (ssh, mut begun) = self.ssh(number).await;
        let (key, mut sshd) = self.sshd();
        assert_eq!(key, format!("key {number}"));
        assert!(begun.try_recv().is_err(), "nobody has spoken there yet");
        self.says(&mut sshd, b"SSH-2.0\n").await;
        assert_eq!(begun.await, Ok(Ok(())));
        (ssh, sshd)
    }

    async fn says(&mut self, one: &mut DuplexStream, bytes: &[u8]) {
        one.write_all(bytes).await.expect("it is taken");
        self.settle().await;
    }

    fn there(&self) -> Option<WorkHere> {
        let all = self.all[0].others.works(|_| Some(("Workshop", None)));
        let [one] = &all[..] else { panic!("{all:?}") };
        assert_eq!((&one.id, &*one.name), (&self.id(1), "Workshop"));
        one.work.clone()
    }
}

/// `None`: nothing now.
async fn heard(one: &mut DuplexStream) -> Option<Vec<u8>> {
    let mut bytes = vec![0; 64 * 1024];
    let count = now(pin!(one.read(&mut bytes))).await?.expect("bytes");
    bytes.truncate(count);
    Some(bytes)
}

#[tokio::test]
async fn both_say_what_they_have_to_say_and_each_direction_ends_by_itself() {
    let mut two = Two::that_works(WorkRule::Ask).await;
    assert_eq!(two.there(), work(WorkRule::Ask));
    let (mut ssh, mut sshd) = two.talking(7).await;
    assert_eq!(heard(&mut ssh).await.unwrap(), b"SSH-2.0\n");
    two.says(&mut ssh, b"a command").await;
    assert_eq!(heard(&mut sshd).await.unwrap(), b"a command");
    ssh.shutdown().await.unwrap();
    two.settle().await;
    assert_eq!(heard(&mut sshd).await.unwrap(), b"", "no more comes");
    two.says(&mut sshd, b"its answer").await;
    drop(sshd);
    two.settle().await;
    assert_eq!(heard(&mut ssh).await.unwrap(), b"its answer");
    assert_eq!(heard(&mut ssh).await.unwrap(), b"");
}

#[tokio::test]
async fn whoever_is_slow_isnt_sent_more_than_there_is_room_for() {
    let mut two = Two::that_works(WorkRule::Always).await;
    let (mut ssh, mut sshd) = two.talking(1).await;
    heard(&mut ssh).await;
    let piece = [7; 1024];
    let mut said = 0;
    while let Some(count) = now(pin!(ssh.write(&piece))).await {
        said += count.unwrap();
        two.settle().await;
        assert!(said < 2 * BytesKind::Ssh.window(), "it waits by now");
    }
    assert!(said >= BytesKind::Ssh.window(), "{said}");
    let mut came = 0;
    while let Some(bytes) = heard(&mut sshd).await {
        assert!(bytes.iter().all(|byte| *byte == 7));
        came += bytes.len();
        two.settle().await;
    }
    assert_eq!(came, said);
    two.says(&mut ssh, b"goes on").await;
    assert_eq!(heard(&mut sshd).await.unwrap(), b"goes on");
}

/// It hears so although its `sshd` takes nothing at the moment.
#[tokio::test]
async fn one_that_nobody_wants_any_more_ends_there_at_once() {
    let mut two = Two::that_works(WorkRule::Ask).await;
    let (mut ssh, mut sshd) = two.talking(3).await;
    while now(pin!(ssh.write(&[7; 1024]))).await.is_some() {
        two.settle().await;
    }
    drop(ssh);
    two.all[0].others.leave_work(3);
    two.settle().await;
    while heard(&mut sshd)
        .await
        .is_some_and(|bytes| !bytes.is_empty())
    {}
    assert!(sshd.write_all(b"?").await.is_err(), "nobody is there");
    assert!(two.all[0].moves.is_empty());
    // And the next one works.
    two.talking(4).await;
}

#[tokio::test]
async fn never_ends_what_runs_and_lets_nothing_else_in() {
    let mut two = Two::that_works(WorkRule::Always).await;
    let (mut ssh, mut sshd) = two.talking(1).await;
    heard(&mut ssh).await;
    two.set_work(work(WorkRule::Never)).await;
    assert_eq!(two.there(), work(WorkRule::Never));
    assert_eq!(heard(&mut ssh).await.unwrap(), b"");
    assert!(sshd.write_all(b"?").await.is_err());
    let (_, begun) = two.ssh(2).await;
    assert_eq!(begun.await, Ok(Err(BytesProblem::NotAllowed)));
    two.set_work(work(WorkRule::Ask)).await;
    two.talking(3).await;
    // This machine can't any more.
    two.set_work(None).await;
    assert_eq!(two.there(), None);
    let (_, begun) = two.ssh(4).await;
    assert_eq!(begun.await, Ok(Err(BytesProblem::Lost)));
    assert!(two.all[1].room.engine.state().works.is_empty());
}

/// The one that is asked looks at its own rule, whatever the other one believes, and at each word.
#[tokio::test]
async fn the_machine_that_is_worked_on_looks_itself() {
    let mut two = Two::that_works(WorkRule::Ask).await;
    let (mut ssh, mut sshd) = two.talking(1).await;
    heard(&mut ssh).await;
    // (Nothing was told of it yet.)
    two.all[1].room.engine.state().work = work(WorkRule::Never);
    assert_eq!(two.there(), work(WorkRule::Ask));
    two.says(&mut ssh, b"rm").await;
    assert_ne!(heard(&mut sshd).await, Some(b"rm".to_vec()));
    let (_, begun) = two.ssh(2).await;
    assert_eq!(begun.await, Ok(Err(BytesProblem::NotAllowed)));
}

#[tokio::test]
async fn one_that_cant_begin_says_why() {
    let mut two = Two::that_works(WorkRule::Ask).await;
    two.all[1].room.engine.state().refuses_work = Some(BytesProblem::Refused);
    let (_, begun) = two.ssh(1).await;
    assert_eq!(begun.await, Ok(Err(BytesProblem::Refused)));
    // Its `sshd` goes without a word.
    let (_, begun) = two.ssh(2).await;
    drop(two.sshd());
    two.settle().await;
    assert_eq!(begun.await, Ok(Err(BytesProblem::Lost)));
}

#[tokio::test]
async fn with_the_line_goes_what_ran_on_it() {
    let mut two = Two::that_works(WorkRule::Ask).await;
    let (mut ssh, mut sshd) = two.talking(1).await;
    heard(&mut ssh).await;
    two.lose(1).await;
    assert_eq!(two.there(), None);
    assert_eq!(heard(&mut ssh).await.unwrap(), b"");
    assert!(sshd.write_all(b"?").await.is_err());
    let (_, begun) = two.ssh(2).await;
    assert_eq!(begun.await, Ok(Err(BytesProblem::Lost)));
    two.come_back().await;
    assert_eq!(two.there(), work(WorkRule::Ask));
    let (mut ssh, mut sshd) = two.talking(3).await;
    heard(&mut ssh).await;
    // The person takes the machine out there.
    let here = two.id(0);
    let room = &mut two.all[1].room;
    room.host.remove(&here, room.now);
    two.settle().await;
    assert_eq!(heard(&mut ssh).await.unwrap(), b"");
    assert!(sshd.write_all(b"?").await.is_err());
}

#[tokio::test]
async fn one_machine_has_no_more_than_its_share() {
    let mut two = Two::that_works(WorkRule::Always).await;
    let mut all = Vec::new();
    for number in 0..24 {
        all.push(two.talking(number).await);
    }
    let (_, begun) = two.ssh(24).await;
    assert_eq!(begun.await, Ok(Err(BytesProblem::TooMany)));
    all.pop();
    two.all[0].others.leave_work(23);
    two.settle().await;
    two.talking(25).await;
}

/// It is told nothing of it, and gets none if it asks all the same.
#[tokio::test]
async fn a_phone_never_works_here() {
    let mut room = Room::new();
    room.engine.state().work = work(WorkRule::Always);
    let conn = room
        .come_in(&Phone::new(aere_wire::DeviceKind::Phone))
        .await;
    room.wait(Duration::from_secs(1)).await;
    let events = room.events(conn);
    let mut states = events.iter().filter_map(|event| match event {
        Event::Grants { state } => Some(state),
        _ => None,
    });
    assert_eq!(states.next().expect("it is told what it may").work, None);
    let mut desk = Desk::default();
    let stream = desk.open(BytesKind::Ssh, &opening("a key"));
    for (stream, message) in desk.said() {
        room.line(conn, &aere_wire::line(&Asked::Stream { stream, message }))
            .await;
    }
    for event in room.events(conn) {
        if let Event::Stream { stream, message } = event {
            desk.hear(stream, message);
        }
    }
    let no = Heard::Ended(Some(BytesProblem::NotAllowed));
    assert_eq!(desk.heard(), [(stream, no)]);
    assert!(room.engine.state().works.is_empty());
}

/// It is no device here, so only the line says what it is called.
#[tokio::test]
async fn one_added_by_its_address_is_there_for_agents_until_it_takes_this_one_out() {
    let mut two = added_over_ssh().await;
    let there = two.id(1);
    let names = |two: &Two| -> Vec<(String, String)> {
        let all = two.all[0].others.works(|_| None);
        all.into_iter().map(|one| (one.id, one.name)).collect()
    };
    assert_eq!(names(&two), [(there.clone(), "Workshop".to_owned())]);
    takes_it_out_unheard(&mut two);
    two.wait(3).await;
    assert_eq!(names(&two), []);
    // An agent that still tries brings no question up there.
    for _ in 0..3 {
        let one = &mut two.all[0];
        one.others.tries(&there, one.room.now);
        two.wait(20).await;
        assert!(!two.is_asked(1) && two.lines.is_empty());
    }
}

/// It could take another one's name just before an agent works on it, and a yes from before is none for the day it lets this one in again.
#[tokio::test]
async fn one_added_by_its_address_keeps_its_first_name_and_is_let_in_anew() {
    let mut two = added_over_ssh().await;
    let one = |two: &Two| {
        let all = two.all[0].others.works(|_| None);
        let [one] = &all[..] else { panic!("{all:?}") };
        one.clone()
    };
    let first = one(&two);
    assert_eq!((&*first.name, &first.old_name), ("Workshop", &None));
    // Another line of the same connection.
    two.break_lines();
    two.wait(60).await;
    assert_eq!(one(&two).let_in, first.let_in);
    takes_it_out_unheard(&mut two);
    // Its Aere opens again, by another name.
    let room = &mut two.all[1].room;
    let mut gate = Gate::new(room.identity.clone(), "Mac mini", Vec::new(), true);
    std::mem::swap(&mut room.host.gate, &mut gate);
    two.wait(3).await;
    asks_after_a_try_again(&mut two).await;
    let now = one(&two);
    assert_eq!(now.old_name.as_deref(), Some("Workshop"), "{now:?}");
    assert_eq!(&*now.name, "Mac mini");
    assert_eq!(now.let_in, first.let_in + 1);
}

/// Nothing arrives there any more, and no system says so: what is said is no question that would be waited for.
#[tokio::test]
async fn a_line_that_takes_what_is_said_and_never_answers_is_given_up() {
    let mut two = Two::that_works(WorkRule::Always).await;
    let (mut ssh, _sshd) = two.talking(1).await;
    heard(&mut ssh).await;
    two.wait(3).await;
    let on_after = async |two: &mut Two, seconds| {
        let one = &mut two.all[0];
        one.room.now.steady += Duration::from_secs(seconds);
        one.others.tick(&mut one.room.host.gate, one.room.now);
        // (Only this machine goes on: nothing is passed on.)
        while two.go_on(0).await {}
        shown(two, 0)[0].is_on()
    };
    assert!(on_after(&mut two, 300).await, "at rest nobody asks");
    ssh.write_all(b"a key").await.unwrap();
    assert!(on_after(&mut two, 0).await);
    assert!(on_after(&mut two, 2).await);
    assert!(on_after(&mut two, 19).await);
    assert!(!on_after(&mut two, 1).await);
}
