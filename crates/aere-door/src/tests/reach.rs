//! This machine opens another one: both sides are ours here, without a socket or a clock.

use std::sync::Arc;
use std::time::{Duration, Instant};

use aere_secure::{Identity, sign_of};
use aere_wire::{About, Event, Id, Numbered, Project, Projects, Refusal, Request as Asked};

use super::fake::{project, thread};
use super::room::{Room, directly};
use crate::reach::{Act, Link, State, Trouble};

struct Pair {
    room: Room,
    link: Link,
    identity: Arc<Identity>,
    conn: Option<u64>,
    /// Whether the way there works.
    is_near: bool,
    dials: usize,
    /// What the link told, without the lines.
    told: Vec<Act>,
}

impl Pair {
    /// That machine has a project with a chat, and lets others in.
    fn new() -> Self {
        let mut room = Room::new();
        let path = room.home.join("code/app");
        {
            let mut state = room.engine.state();
            state
                .projects
                .push(project("p1", "App", &path.to_string_lossy()));
            state.threads.push(thread("t1", "p1"));
        }
        room.host.share(true, room.now);
        room.host.gate.set_looking(true);
        let identity = Arc::new(Identity::new());
        let link = Link::connecting(identity.clone(), "Laptop", None);
        Self {
            room,
            link,
            identity,
            conn: None,
            is_near: true,
            dials: 0,
            told: Vec::new(),
        }
    }

    async fn settle(&mut self) {
        loop {
            let acts = self.link.take_out();
            let is_quiet = acts.is_empty();
            for act in acts {
                match act {
                    Act::Dial => {
                        self.dials += 1;
                        if self.is_near {
                            self.conn = Some(self.room.open(directly()));
                            let now = self.room.now.steady;
                            self.link.opened(Some("a line".into()), now);
                        } else {
                            self.link.ended(self.room.now.steady);
                        }
                    }
                    Act::Send(line) => {
                        if let Some(conn) = self.conn {
                            self.room.line(conn, &line).await;
                        }
                    }
                    Act::HangUp => {
                        if let Some(conn) = self.conn.take() {
                            self.room.host.closed(conn, self.room.now);
                        }
                    }
                    told => self.told.push(told),
                }
            }
            self.room.settle().await;
            let lines = self.conn.map(|conn| self.room.lines(conn));
            let lines = lines.unwrap_or_default();
            if is_quiet && lines.is_empty() {
                return;
            }
            for line in lines {
                self.link.heard(&line, self.room.now.steady);
            }
        }
    }

    async fn wait(&mut self, time: Duration) {
        self.room.wait(time).await;
        self.link.tick(self.room.now.steady);
        self.settle().await;
        // What the other machine says a moment later.
        self.room.wait(Duration::from_millis(400)).await;
        self.settle().await;
    }

    async fn connect(&mut self) {
        self.link.connect(self.room.now.steady);
        self.settle().await;
    }

    /// Connected, with a yes on the other machine.
    async fn allowed() -> Self {
        let mut pair = Self::new();
        pair.connect().await;
        let State::Waits { code } = pair.link.state().clone() else {
            panic!("it asks its person: {:?}", pair.link.state());
        };
        assert!(pair.room.host.answer(true, &code, pair.room.now));
        pair.settle().await;
        pair.link.is_kept();
        let (kind, route) = ("linux".into(), None);
        let about = About { kind, route };
        pair.link.say(&Asked::Mutual { about });
        pair.wait(Duration::from_secs(1)).await;
        assert_eq!(*pair.link.state(), State::On);
        pair
    }

    fn chat(&self) -> Id {
        let said = self.link.said().expect("said at the start");
        let chat = said.projects[0].threads[0].id.parse();
        chat.expect("an id")
    }

    fn send(&self, id: &str) -> Asked {
        let said = self.link.said().expect("said at the start");
        Asked::Send {
            id: id.into(),
            project: said.projects[0].id.parse().expect("an id"),
            chat: Some(self.chat()),
            text: "Go on".into(),
            files: None,
            next: None,
        }
    }

    fn done(&mut self) -> Vec<(String, Option<String>)> {
        let told = std::mem::take(&mut self.told).into_iter();
        let done = told.filter_map(|act| match act {
            Act::Done { press, problem } => Some((press, problem)),
            _ => None,
        });
        done.collect()
    }

    /// The line breaks, and neither side was told.
    fn break_line(&mut self) {
        if let Some(conn) = self.conn.take() {
            self.room.host.closed(conn, self.room.now);
        }
        self.link.ended(self.room.now.steady);
    }
}

#[tokio::test]
async fn a_machine_that_said_yes_shows_its_projects() {
    let pair = Pair::allowed().await;
    let name = pair.told.iter().find_map(|act| match act {
        Act::IsOn { name, .. } => Some(name.as_str()),
        _ => None,
    });
    assert_eq!(name, Some("Workshop"));
    let said = pair.link.said().expect("said at the start");
    let names: Vec<_> = said.projects.iter().map(|one| &*one.name).collect();
    assert_eq!(names, ["App", "App"]);
    assert_eq!(said.projects[0].threads.len(), 1);
    let is_at = |act: &Act| matches!(act, Act::IsAt(about) if about.kind == "linux");
    assert!(pair.told.iter().any(is_at));
}

#[tokio::test]
async fn a_chat_there_is_shown_as_long_as_somebody_looks() {
    let mut pair = Pair::allowed().await;
    let chat = pair.chat();
    // In two windows.
    for _ in 0..2 {
        assert!(pair.link.watch(chat, pair.room.now.steady));
    }
    assert!(pair.link.chat(chat).is_none());
    pair.wait(Duration::from_secs(1)).await;
    assert!(pair.told.contains(&Act::Chat(chat)));
    let title = |pair: &Pair| {
        let chat = pair.link.chat(chat).expect("it is watched");
        chat.expect("it is there").state.title.clone()
    };
    let before = title(&pair);
    let mut renamed = pair.room.engine.state().threads[0].clone();
    renamed.title = "Another name".into();
    pair.room
        .engine
        .happen(loft_protocol::Event::ThreadUpdated { thread: renamed });
    pair.wait(Duration::from_secs(1)).await;
    assert_ne!(before, "Another name");
    assert_eq!(title(&pair), "Another name");
    pair.link.unwatch(chat);
    assert!(pair.link.chat(chat).is_some());
    pair.link.unwatch(chat);
    assert!(pair.link.chat(chat).is_none());
}

/// Its answer may get lost, and then nobody can tell. So it is sent again, and that machine does it once.
#[tokio::test]
async fn a_press_is_done_once_also_when_the_line_breaks() {
    let mut pair = Pair::allowed().await;
    pair.link.press(pair.send("one"), pair.room.now.steady);
    pair.settle().await;
    pair.wait(Duration::from_secs(1)).await;
    assert_eq!(pair.done(), [("one".to_owned(), None)]);
    // It arrives, and the answer doesn't.
    pair.link.press(pair.send("two"), pair.room.now.steady);
    let conn = pair.conn.expect("a line");
    for act in pair.link.take_out() {
        if let Act::Send(line) = act {
            pair.room.line(conn, &line).await;
        }
    }
    pair.break_line();
    pair.wait(Duration::from_secs(3)).await;
    pair.wait(Duration::from_secs(1)).await;
    assert_eq!(pair.done(), [("two".to_owned(), None)]);
    let told = pair.room.engine.told();
    let is_message = |request: &&loft_protocol::Request| {
        matches!(request, loft_protocol::Request::Enqueue { .. })
    };
    assert_eq!(told.iter().filter(is_message).count(), 2);
    // Never known, once the person has moved on.
    pair.is_near = false;
    pair.link.press(pair.send("three"), pair.room.now.steady);
    pair.break_line();
    pair.wait(Duration::from_secs(125)).await;
    let done = pair.done();
    assert!(matches!(&done[..], [(id, Some(_))] if id == "three"));
    pair.link.press(pair.send("four"), pair.room.now.steady);
    pair.settle().await;
    assert!(matches!(&pair.done()[..], [(id, Some(_))] if id == "four"));
}

/// It isn't asked again by itself: whoever still wants to know does that.
#[tokio::test]
async fn folders_are_told_or_the_line_broke() {
    let mut pair = Pair::allowed().await;
    let now = pair.room.now.steady;
    pair.link.folders("one".into(), None, now);
    pair.wait(Duration::from_secs(1)).await;
    let told = |pair: &mut Pair| {
        let told = std::mem::take(&mut pair.told).into_iter();
        let folders = told.filter_map(|act| match act {
            Act::Folders { id, folders } => Some((id, folders)),
            _ => None,
        });
        folders.collect::<Vec<_>>()
    };
    assert!(matches!(&told(&mut pair)[..], [(id, Some(_))] if id == "one"));
    pair.link.folders("two".into(), None, pair.room.now.steady);
    pair.break_line();
    pair.settle().await;
    assert!(matches!(&told(&mut pair)[..], [(id, None)] if id == "two"));
}

#[tokio::test]
async fn it_comes_back_by_itself_and_later_each_time() {
    let mut pair = Pair::allowed().await;
    let chat = pair.chat();
    pair.link.watch(chat, pair.room.now.steady);
    pair.wait(Duration::from_secs(1)).await;
    pair.is_near = false;
    pair.dials = 0;
    pair.break_line();
    assert_eq!(*pair.link.state(), State::Trouble(Trouble::Lost));
    // After 2, 4 and 8 seconds.
    for (seconds, dials) in [(1, 0), (2, 1), (2, 1), (3, 2), (5, 2), (4, 3)] {
        pair.wait(Duration::from_secs(seconds)).await;
        assert_eq!(pair.dials, dials);
    }
    assert!(pair.link.said().is_some() && pair.link.chat(chat).is_some());
    pair.is_near = true;
    pair.link.network_changed(pair.room.now.steady);
    pair.settle().await;
    assert_eq!(*pair.link.state(), State::On);
    assert!(pair.link.chat(chat).is_some_and(|chat| chat.is_ok()));
}

/// A machine that is known and never there: how long it waits before each try.
#[test]
fn the_pauses_grow_and_begin_anew() {
    let mut now = Instant::now();
    let identity = Arc::new(Identity::new());
    let mut link = Link::new(identity, "Laptop", "a key".into());
    link.connect(now);
    for seconds in [2, 4, 8, 16, 32, 64, 128, 256, 300, 300] {
        assert_eq!(*link.state(), State::Reaching);
        link.ended(now);
        assert_eq!(link.deadline(), Some(now + Duration::from_secs(seconds)));
        now += Duration::from_secs(seconds);
        link.tick(now);
    }
    link.ended(now);
    link.network_changed(now);
    link.ended(now);
    assert_eq!(link.deadline(), Some(now + Duration::from_secs(2)));
}

#[test]
fn whoever_says_all_the_time_that_it_is_there_changes_little() {
    let start = Instant::now();
    let identity = Arc::new(Identity::new());
    let mut link = Link::new(identity, "Laptop", "a key".into());
    link.connect(start);
    let mut dials = Vec::new();
    // It says so while it is tried, too.
    for tenths in 0..600 {
        let now = start + Duration::from_millis(100 * tenths);
        link.hint(now);
        link.tick(now);
        for act in link.take_out() {
            if act == Act::Dial {
                dials.push(tenths / 10);
                link.hint(now);
                link.ended(now);
            }
        }
    }
    assert_eq!(dials, [0, 2, 6, 14, 24, 34, 44, 54]);
}

/// The person picked one by its mark, and another one is at its address: they are shown no digits.
#[tokio::test]
async fn one_that_was_picked_has_to_be_the_one() {
    let mut pair = Pair::new();
    let own = sign_of(pair.room.identity.id());
    for (sign, is_it) in [("0123456789abcdef".to_owned(), false), (own, true)] {
        pair.link = Link::connecting(pair.identity.clone(), "Laptop", Some(sign));
        pair.connect().await;
        let state = pair.link.state();
        assert_eq!(matches!(state, State::Waits { .. }), is_it, "{state:?}");
        assert_eq!(pair.room.host.gate.asking().is_some(), is_it);
    }
}

/// Something answers there, and then says nothing at all.
#[test]
fn a_line_that_stays_silent_is_given_up() {
    let now = Instant::now();
    let identity = Arc::new(Identity::new());
    let key = Identity::new().id().to_owned();
    let new = Link::connecting(identity.clone(), "Laptop", None);
    let known = Link::new(identity, "Laptop", key);
    for (mut link, patience) in [(new, 3), (known, 40)] {
        link.connect(now);
        link.opened(Some("a line".into()), now);
        link.tick(now + Duration::from_secs(patience - 1));
        assert_eq!(*link.state(), State::Reaching);
        link.tick(now + Duration::from_secs(patience));
        assert_eq!(*link.state(), State::Trouble(Trouble::Unreachable));
        assert!(link.take_out().contains(&Act::HangUp));
        let is_tried_again = link.deadline().is_some();
        assert_eq!(is_tried_again, patience == 40, "else the person does it");
    }
}

/// The page of one of its chats is opened meanwhile. Nothing can come of it yet, and nobody's answer is waited for less long.
#[tokio::test]
async fn looking_at_a_chat_disturbs_nothing_while_it_isnt_there() {
    let mut pair = Pair::new();
    pair.connect().await;
    let before = pair.link.deadline();
    assert!(pair.link.watch(Id::new(), pair.room.now.steady));
    assert_eq!(pair.link.deadline(), before);
    assert!(matches!(pair.link.state(), State::Waits { .. }));

    let mut pair = Pair::allowed().await;
    pair.is_near = false;
    pair.break_line();
    pair.settle().await;
    let before = (pair.link.state().clone(), pair.link.deadline());
    assert!(pair.link.watch(Id::new(), pair.room.now.steady));
    assert_eq!((pair.link.state().clone(), pair.link.deadline()), before);
}

/// It goes on talking, but never says what came of it: the person hears that nobody knows, and it can't come back to it later.
#[tokio::test]
async fn a_press_isnt_open_for_ever() {
    let mut pair = Pair::allowed().await;
    let now = pair.room.now.steady;
    let asked = pair.send("never answered");
    pair.room.is_slow = true;
    pair.link.press(asked, now);
    pair.wait(Duration::from_secs(15)).await;
    for _ in 0..7 {
        assert_eq!(pair.done(), []);
        pair.wait(Duration::from_secs(15)).await;
    }
    assert_eq!(*pair.link.state(), State::On);
    let over = std::mem::take(&mut pair.told);
    let is_over = |act: &Act| matches!(act, Act::Done { press, problem: Some(_) } if press == "never answered");
    assert!(over.iter().any(is_over), "{over:?}");
}

/// It proved that it is the one. Then it may take longer until its person sees the digits.
#[tokio::test]
async fn the_right_machine_has_more_time() {
    let mut pair = Pair::new();
    let now = pair.room.now.steady;
    pair.link.connect(now);
    pair.link.opened(Some("a line".into()), now);
    let conn = pair.room.open(directly());
    for act in pair.link.take_out() {
        if let Act::Send(line) = act {
            pair.room.line(conn, &line).await;
        }
    }
    for line in pair.room.lines(conn) {
        pair.link.heard(&line, now);
    }
    assert!(pair.link.is_it());
    pair.link.tick(now + Duration::from_secs(19));
    assert_eq!(*pair.link.state(), State::Reaching);
    pair.link.tick(now + Duration::from_secs(20));
    assert_eq!(*pair.link.state(), State::Trouble(Trouble::Unreachable));
}

#[tokio::test]
async fn a_no_stays_a_no() {
    let mut pair = Pair::new();
    pair.connect().await;
    let State::Waits { code } = pair.link.state().clone() else {
        panic!("it asks its person");
    };
    pair.room.host.answer(false, &code, pair.room.now);
    pair.settle().await;
    let denied = State::Trouble(Trouble::Refused(Refusal::Denied));
    assert_eq!(*pair.link.state(), denied);
    pair.wait(Duration::from_secs(600)).await;
    assert_eq!((pair.dials, pair.link.deadline()), (1, None));
    // Removed there later: the same.
    let mut pair = Pair::allowed().await;
    pair.room.host.remove(pair.identity.id(), pair.room.now);
    pair.settle().await;
    assert!(matches!(pair.link.state(), State::Trouble(_)));
    pair.wait(Duration::from_secs(600)).await;
    assert_eq!((pair.dials, pair.link.deadline()), (1, None));
}

/// Nothing is sent to see whether it is there, until somebody wants something.
#[tokio::test]
async fn a_quiet_line_costs_nothing_and_a_dead_one_is_noticed() {
    let mut pair = Pair::allowed().await;
    pair.told.clear();
    assert_eq!(pair.link.deadline(), None);
    pair.wait(Duration::from_secs(3_600)).await;
    assert_eq!(*pair.link.state(), State::On);
    pair.link.check(pair.room.now.steady);
    pair.settle().await;
    assert!(pair.told.contains(&Act::IsThere(true)));
    assert_eq!(pair.link.deadline(), None);
    // The system hasn't noticed yet.
    pair.link.check(pair.room.now.steady);
    pair.link.take_out();
    pair.room.now.steady += Duration::from_secs(20);
    pair.link.tick(pair.room.now.steady);
    assert_eq!(*pair.link.state(), State::Trouble(Trouble::Lost));
    assert!(pair.link.take_out().contains(&Act::IsThere(false)));
}

#[tokio::test]
async fn another_machine_at_its_address_gets_nothing() {
    let mut pair = Pair::allowed().await;
    let mut stranger = Pair::new();
    stranger.room.now = pair.room.now;
    pair.break_line();
    pair.room = stranger.room;
    pair.wait(Duration::from_secs(3)).await;
    assert_eq!(*pair.link.state(), State::Trouble(Trouble::OtherMachine));
    let asked = pair.room.host.gate.asking();
    assert!(asked.is_none(), "it never proved who it is there");
    // This one may be somewhere else for now.
    assert!(pair.link.deadline().is_some());
}

#[tokio::test]
async fn of_very_many_projects_some_are_kept() {
    let mut pair = Pair::allowed().await;
    let project = |name: String| Project {
        id: Id::new(),
        name,
        icon: None,
        folder_line: String::new(),
        profile: None,
        needs_you: 0,
        coordinator: None,
        threads: Vec::new(),
        thread_agent: None,
        thread_models: None,
        coordinator_models: None,
        is_muted: None,
    };
    let projects = Projects {
        projects: (0..501)
            .map(|n| project(format!("App\u{202e} {n}\n")))
            .collect(),
        ..Projects::default()
    };
    let projects = Box::new(projects);
    let event = Some(Event::Projects { projects });
    let line = aere_wire::line(&Numbered { n: 9, event });
    pair.link.heard(&line, pair.room.now.steady);
    let all = &pair.link.said().expect("some").projects;
    assert_eq!((all.len(), &*all[499].name), (500, "App 499"));
}

/// Lines that no machine of ours would send.
#[tokio::test]
async fn what_it_doesnt_know_or_didnt_ask_for_is_passed_over() {
    let mut pair = Pair::allowed().await;
    pair.told.clear();
    let now = pair.room.now.steady;
    for line in [
        "",
        "not json",
        r#"{"n":9223372036854775807,"event":{"pong":{}}}"#,
        r#"{"n":-5,"event":{"somethingNew":{}}}"#,
        r#"{"n":3,"event":{"done":{"id":"never sent"}}}"#,
        r#"{"n":4,"event":{"gone":{"chat":"00000000-0000-0000-0000-000000000001"}}}"#,
        r#"{"n":5,"event":{"folders":{"id":"never asked","folders":{"folders":[]}}}}"#,
    ] {
        pair.link.heard(line.as_bytes(), now);
    }
    assert_eq!(pair.link.take_out(), []);
    assert_eq!(*pair.link.state(), State::On);
}
