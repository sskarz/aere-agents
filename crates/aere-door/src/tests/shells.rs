//! A terminal for a device: only for one the person here allowed it, and only for as long as they do.

use std::time::Duration;

use aere_wire::{
    BytesKind, BytesProblem, Desk, DeviceKind, Ending, Event, GrantAsk, GrantState, Grants, Heard,
    Id, Request as Asked, ScreenGrant, Terminal, TerminalOpening, TerminalSize, TerminalWord,
};
use loft_protocol::ThreadId;

use super::fake::{CHAT, FakeShells, shell};
use super::room::{Phone, Room, directly};
use crate::chat::wire_id;
use crate::host::Wish;

const SECOND: Duration = Duration::from_secs(1);
const TERMINAL: Grants = Grants {
    screen: ScreenGrant::Off,
    terminal: true,
};

/// The device's side of one connection.
#[derive(Default)]
struct Window {
    conn: u64,
    desk: Desk,
    grants: Vec<GrantState>,
    lists: Vec<Vec<Terminal>>,
    heard: Vec<(i64, Heard)>,
}

impl Window {
    /// Says what it has to say, and hears what comes of it.
    async fn go(&mut self, room: &mut Room) {
        loop {
            for (stream, message) in self.desk.said() {
                let line = aere_wire::line(&Asked::Stream { stream, message });
                room.line(self.conn, &line).await;
            }
            let events = room.events(self.conn);
            if events.is_empty() {
                return;
            }
            for event in events {
                match event {
                    Event::Stream { stream, message } => self.desk.hear(stream, message),
                    Event::Grants { state } => self.grants.push(state),
                    Event::Terminals { terminals } => self.lists.push(terminals),
                    _ => {}
                }
                self.heard.extend(self.desk.heard());
            }
        }
    }

    async fn open(&mut self, room: &mut Room, what: &TerminalOpening) -> i64 {
        let stream = self.desk.open(BytesKind::Terminal, what);
        self.go(room).await;
        stream
    }

    fn heard(&mut self) -> Vec<Heard> {
        std::mem::take(&mut self.heard)
            .into_iter()
            .map(|(_, heard)| heard)
            .collect()
    }

    /// What came as bytes, which are through then.
    fn text(&mut self) -> String {
        let mut text = Vec::new();
        for (stream, heard) in std::mem::take(&mut self.heard) {
            if let Heard::Bytes(bytes) = heard {
                self.desk.took(stream, bytes.0.len());
                text.extend(bytes.0);
            }
        }
        String::from_utf8(text).expect("text")
    }

    fn words(&mut self) -> Vec<TerminalWord> {
        let heard = self.heard().into_iter().filter_map(|heard| match heard {
            Heard::Word(word) => aere_wire::read(word.as_bytes()),
            _ => None,
        });
        heard.collect()
    }
}

fn new(id: Id) -> TerminalOpening {
    TerminalOpening {
        terminal: id,
        chat: Some(wire_id(CHAT)),
        project: None,
        is_known: false,
        size: TerminalSize::new(90, 30),
        have: None,
    }
}

fn known(id: Id, have: Option<i64>) -> TerminalOpening {
    TerminalOpening {
        is_known: true,
        have,
        ..new(id)
    }
}

async fn window(room: &mut Room, phone: &Phone) -> Window {
    let conn = room.come_in(phone).await;
    let mut window = Window {
        conn,
        ..Window::default()
    };
    room.wait(SECOND).await;
    window.go(room).await;
    window
}

async fn allowed(room: &mut Room, phone: &Phone) -> Window {
    let mut window = window(room, phone).await;
    assert!(room.host.grant(phone.identity.id(), TERMINAL, room.now));
    room.settle().await;
    window.go(room).await;
    window
}

fn terminals(room: &Room) -> std::sync::Arc<super::fake::Fake> {
    room.engine.clone()
}

fn did(shells: &FakeShells) -> Vec<String> {
    shells.did()
}

fn wish(phone: &Phone) -> Wish {
    Wish {
        device: phone.identity.id().into(),
        ask: GrantAsk::Terminal,
    }
}

fn ask(id: &str, ask: GrantAsk) -> Asked {
    Asked::AskGrant { id: id.into(), ask }
}

#[tokio::test]
async fn one_without_the_yes_gets_nothing() {
    let (mut room, phone) = (Room::new(), Phone::new(DeviceKind::Phone));
    let engine = terminals(&room);
    engine.terminals().is_there(shell(Id::new()));
    let mut window = window(&mut room, &phone).await;
    // It is told what it could ask for, and not what there is.
    let state = window.grants.pop().expect("said at the start");
    assert_eq!((state.grants, state.asking), (Grants::NONE, None));
    assert_eq!(state.offers, ["terminal"]);
    assert!(window.lists.is_empty());
    for kind in BytesKind::ALL {
        window.desk.open(kind, &new(Id::new()));
        window.go(&mut room).await;
        let no = Heard::Ended(Some(BytesProblem::NotAllowed));
        assert_eq!(window.heard(), [no]);
    }
    let there = engine.terminals().state().shells[0].shell.id;
    window.open(&mut room, &known(there, None)).await;
    let no = Heard::Ended(Some(BytesProblem::NotAllowed));
    assert_eq!(window.heard(), [no]);
    assert_eq!(did(engine.terminals()), [] as [String; 0]);
}

#[tokio::test]
async fn the_yes_is_for_that_device_and_never_for_the_screen() {
    let (mut room, phone) = (Room::new(), Phone::new(DeviceKind::Phone));
    let other = Phone::new(DeviceKind::Phone);
    let engine = terminals(&room);
    let there = shell(Id::new());
    engine.terminals().is_there(there.clone());
    let mut without = window(&mut room, &other).await;
    let mut with = window(&mut room, &phone).await;
    let all = Grants {
        screen: ScreenGrant::Control,
        terminal: true,
    };
    room.host.grant(phone.identity.id(), all, room.now);
    room.settle().await;
    with.go(&mut room).await;
    without.go(&mut room).await;
    assert_eq!(with.grants.last().map(|state| state.grants), Some(TERMINAL));
    let list = with.lists.pop().expect("those that are here");
    assert_eq!((list[0].id, list[0].name.as_str()), (there.id, "zsh"));
    assert_eq!(list[0].chat, Some(wire_id(CHAT)));
    assert!(without.lists.is_empty());
    assert_eq!(
        without.grants.last().map(|it| it.grants),
        Some(Grants::NONE)
    );
    with.desk.open(BytesKind::Screen, &new(Id::new()));
    with.go(&mut room).await;
    let no = Heard::Ended(Some(BytesProblem::NotAllowed));
    assert_eq!(with.heard(), [no]);
}

#[tokio::test]
async fn a_shell_is_opened_used_and_closed() {
    let (mut room, phone) = (Room::new(), Phone::new(DeviceKind::Phone));
    let engine = terminals(&room);
    let shells = engine.terminals();
    let mut window = allowed(&mut room, &phone).await;
    let id = Id::new();
    let stream = window.open(&mut room, &new(id)).await;
    assert_eq!(did(shells), ["open 90x30", "use 90x30"]);
    assert_eq!(
        window.words(),
        [TerminalWord::From {
            place: 0,
            modes: String::new(),
            live: 0
        }]
    );
    assert!(room.host.uses_terminal(phone.identity.id()));
    assert_eq!(window.lists.last().expect("a list").len(), 1);
    let owner = shells.state().shells[0].owner.clone();
    assert_eq!(owner.as_deref(), Some(phone.identity.id()));
    let chat = shells.state().shells[0].shell.chat.clone();
    assert_eq!(chat, Some(ThreadId(CHAT.into())));

    shells.write(id, b"$ ");
    room.settle().await;
    window.go(&mut room).await;
    assert_eq!(window.text(), "$ ");
    window.desk.send(stream, b"ls\r");
    let size = TerminalSize::new(100, 40);
    window.desk.say(stream, &TerminalWord::Size { size });
    window.go(&mut room).await;
    assert_eq!(did(shells), ["type ls\r", "use 100x40"]);

    window.desk.say(stream, &TerminalWord::Close {});
    window.go(&mut room).await;
    assert_eq!(did(shells), ["close", "leave"]);
    let ended = TerminalWord::Ended { code: None };
    assert_eq!(window.words(), [ended]);
    assert_eq!(window.lists.last(), Some(&Vec::new()));
    window.desk.finish(stream);
    window.go(&mut room).await;
    assert!(!room.host.uses_terminal(phone.identity.id()) && window.desk.count() == 0);
}

#[tokio::test]
async fn it_goes_on_without_its_line_and_is_taken_up_where_it_was() {
    let (mut room, phone) = (Room::new(), Phone::new(DeviceKind::Phone));
    let engine = terminals(&room);
    let shells = engine.terminals();
    let mut first = allowed(&mut room, &phone).await;
    let id = Id::new();
    first.open(&mut room, &new(id)).await;
    shells.write(id, b"one ");
    room.settle().await;
    first.go(&mut room).await;
    assert_eq!(first.text(), "one ");
    room.host.closed(first.conn, room.now);
    room.settle().await;
    shells.write(id, b"two ");
    room.settle().await;
    did(shells);

    let mut second = window(&mut room, &phone).await;
    second.open(&mut room, &known(id, Some(4))).await;
    assert_eq!(did(shells), ["use 90x30"]);
    let heard = second.heard.clone();
    let from = TerminalWord::From {
        place: 4,
        modes: String::new(),
        live: 8,
    };
    let in_use = TerminalWord::InUse { is_in_use: true };
    assert_eq!(second.words(), [from, in_use]);
    second.heard = heard;
    assert_eq!(second.text(), "two ");

    // It missed more than is kept: it begins with what there is, and a program that fills the window draws it again.
    shells.state().find(id).expect("it runs").start = 6;
    second.open(&mut room, &known(id, Some(4))).await;
    assert!(did(shells).contains(&"redraw".into()));
    let heard = second.heard.clone();
    let from = TerminalWord::From {
        place: 6,
        modes: "\u{1B}[?1049h".into(),
        live: 8,
    };
    assert!(second.words().contains(&from));
    second.heard = heard;
    assert_eq!(second.text(), "o ");
}

#[tokio::test]
async fn one_asked_for_twice_is_opened_once_and_one_that_is_gone_stays_gone() {
    let (mut room, phone) = (Room::new(), Phone::new(DeviceKind::Phone));
    let engine = terminals(&room);
    let shells = engine.terminals();
    let mut window = allowed(&mut room, &phone).await;
    let id = Id::new();
    window.open(&mut room, &new(id)).await;
    window.open(&mut room, &new(id)).await;
    assert_eq!(shells.state().shells.len(), 1);
    window.heard();
    window.open(&mut room, &known(Id::new(), None)).await;
    let gone = Heard::Ended(Some(BytesProblem::NothingThere));
    assert_eq!(window.heard(), [gone]);
    shells.state().refuses = Some(BytesProblem::TooMany);
    window.open(&mut room, &new(Id::new())).await;
    assert_eq!(window.heard(), [Heard::Ended(Some(BytesProblem::TooMany))]);
    window.desk.open(BytesKind::Terminal, &"nonsense");
    window.go(&mut room).await;
    assert_eq!(window.heard(), [Heard::Ended(Some(BytesProblem::Refused))]);
}

#[tokio::test]
async fn what_its_shell_wrote_last_comes_before_the_end() {
    let (mut room, phone) = (Room::new(), Phone::new(DeviceKind::Phone));
    let engine = terminals(&room);
    let shells = engine.terminals();
    let mut window = allowed(&mut room, &phone).await;
    let id = Id::new();
    let stream = window.open(&mut room, &new(id)).await;
    window.heard();
    // More than may be under way at once.
    let much = "x".repeat(300_000);
    shells.write(id, much.as_bytes());
    shells.end(id, 3);
    room.settle().await;
    let mut text = String::new();
    let mut words = Vec::new();
    while window.desk.is_open(stream) {
        window.go(&mut room).await;
        let heard = window.heard.clone();
        words.extend(window.words());
        window.heard = heard;
        let new = window.text();
        if new.is_empty() {
            window.desk.finish(stream);
        }
        text += &new;
    }
    assert_eq!(text, much);
    assert_eq!(words, [TerminalWord::Ended { code: Some(3) }]);

    // Whoever doesn't take it doesn't keep it.
    let id = Id::new();
    window.open(&mut room, &new(id)).await;
    shells.write(id, much.as_bytes());
    shells.end(id, 0);
    room.settle().await;
    room.wait(Duration::from_secs(31)).await;
    window.go(&mut room).await;
    let ended = window.heard().pop();
    assert_eq!(ended, Some(Heard::Ended(Some(BytesProblem::NothingThere))));
}

#[tokio::test]
async fn it_has_the_size_of_whoever_used_it_last() {
    let mut room = Room::new();
    let engine = terminals(&room);
    let shells = engine.terminals();
    let mut phone = allowed(&mut room, &Phone::new(DeviceKind::Phone)).await;
    let mut laptop = allowed(&mut room, &Phone::new(DeviceKind::Mac)).await;
    let id = Id::new();
    let on_phone = phone.open(&mut room, &new(id)).await;
    phone.heard();
    let wide = TerminalSize::new(200, 50);
    let there = TerminalOpening {
        size: wide,
        ..known(id, None)
    };
    let on_laptop = laptop.open(&mut room, &there).await;
    phone.go(&mut room).await;
    let in_use = |is_in_use| TerminalWord::InUse { is_in_use };
    let size = |size| TerminalWord::Size { size };
    assert_eq!(phone.words(), [in_use(false), size(wide)]);
    assert_eq!(laptop.words()[1..], [in_use(true)]);
    // The person goes on at the phone.
    let small = TerminalSize::new(40, 20);
    phone.desk.say(on_phone, &size(small));
    phone.go(&mut room).await;
    laptop.go(&mut room).await;
    assert_eq!(phone.words(), [in_use(true)]);
    assert_eq!(laptop.words(), [in_use(false), size(small)]);
    // Then at this machine.
    shells.use_here(id, (120, 40));
    room.settle().await;
    phone.go(&mut room).await;
    laptop.go(&mut room).await;
    let own = size(TerminalSize::new(120, 40));
    assert_eq!(phone.words(), [in_use(false), own.clone()]);
    assert_eq!(laptop.words(), [own]);
    // One leaves that used it: the other one is it.
    phone.desk.say(on_phone, &size(small));
    phone.go(&mut room).await;
    did(shells);
    phone.desk.end(on_phone, BytesProblem::Lost);
    phone.go(&mut room).await;
    laptop.go(&mut room).await;
    assert_eq!(laptop.words().last(), Some(&in_use(true)));
    assert_eq!(did(shells), [] as [String; 0]);
    laptop.desk.end(on_laptop, BytesProblem::Lost);
    laptop.go(&mut room).await;
    assert_eq!(did(shells), ["leave"]);
    assert_eq!(shells.state().shells.len(), 1, "it goes on");
}

/// Its line was gone for a while. By itself it takes the terminal from nobody who uses it by now.
#[tokio::test]
async fn one_that_comes_back_leaves_it_to_whoever_uses_it() {
    let mut room = Room::new();
    let engine = terminals(&room);
    let shells = engine.terminals();
    let (phone, mac) = (Phone::new(DeviceKind::Phone), Phone::new(DeviceKind::Mac));
    let in_use = |is_in_use| TerminalWord::InUse { is_in_use };
    let size = |size| TerminalWord::Size { size };
    let mut first = allowed(&mut room, &phone).await;
    let id = Id::new();
    first.open(&mut room, &new(id)).await;
    let mut laptop = allowed(&mut room, &mac).await;
    room.host.closed(first.conn, room.now);
    let wide = TerminalSize::new(200, 50);
    let there = TerminalOpening {
        size: wide,
        ..known(id, None)
    };
    let on_laptop = laptop.open(&mut room, &there).await;
    did(shells);
    laptop.heard();

    let mut again = window(&mut room, &phone).await;
    let stream = again.open(&mut room, &known(id, Some(0))).await;
    laptop.go(&mut room).await;
    assert_eq!(again.words()[1..], [in_use(false), size(wide)]);
    assert_eq!(laptop.words(), []);
    assert_eq!(did(shells), [] as [String; 0]);
    // Working in it takes it, as ever.
    let small = TerminalSize::new(40, 20);
    again.desk.say(stream, &size(small));
    again.go(&mut room).await;
    laptop.go(&mut room).await;
    assert_eq!(again.words(), [in_use(true)]);
    assert_eq!(laptop.words(), [in_use(false), size(small)]);

    // Its line from before may be there still: that is no other one.
    let mut anew = window(&mut room, &phone).await;
    anew.open(&mut room, &known(id, Some(0))).await;
    again.go(&mut room).await;
    assert_eq!(anew.words()[1..], [in_use(true)]);
    assert_eq!(again.words()[0], in_use(false));
    // Another window of the same device is.
    anew.open(&mut room, &known(id, Some(0))).await;
    let ninety = size(TerminalSize::new(90, 30));
    assert_eq!(anew.words()[1..], [in_use(false), ninety]);

    // Nobody else is there any more, and at this machine somebody typed.
    for conn in [again.conn, anew.conn] {
        room.host.closed(conn, room.now);
    }
    laptop.desk.end(on_laptop, BytesProblem::Lost);
    laptop.go(&mut room).await;
    (shells.state().find(id).expect("it runs").shell).is_used_here = true;
    did(shells);
    let mut last = window(&mut room, &phone).await;
    last.open(&mut room, &known(id, Some(0))).await;
    assert_eq!(last.words()[1], in_use(false));
    assert_eq!(did(shells), [] as [String; 0]);
}

/// It left and came back at once, and only then is heard what the engine said as it left.
#[tokio::test]
async fn what_was_said_as_it_left_doesnt_take_it_from_one_that_is_back() {
    let mut room = Room::new();
    let engine = terminals(&room);
    let shells = engine.terminals();
    let mut phone = allowed(&mut room, &Phone::new(DeviceKind::Phone)).await;
    let id = Id::new();
    let stream = phone.open(&mut room, &new(id)).await;
    phone.desk.end(stream, BytesProblem::Lost);
    phone.go(&mut room).await;
    phone.open(&mut room, &known(id, Some(0))).await;
    phone.heard();
    did(shells);
    let left = crate::ShellChange::UsedHere((90, 30));
    let left = crate::Change::Shell(id, left);
    shells.state().changes.push_back(left);
    room.settle().await;
    phone.go(&mut room).await;
    assert_eq!(phone.words(), []);
    // Whoever really goes into it at this machine has it.
    shells.use_here(id, (120, 40));
    room.settle().await;
    phone.go(&mut room).await;
    let size = TerminalSize::new(120, 40);
    let taken = [
        TerminalWord::InUse { is_in_use: false },
        TerminalWord::Size { size },
    ];
    assert_eq!(phone.words(), taken);
}

#[tokio::test]
async fn what_is_pasted_waits_for_the_program() {
    let (mut room, phone) = (Room::new(), Phone::new(DeviceKind::Phone));
    let engine = terminals(&room);
    let shells = engine.terminals();
    let mut window = allowed(&mut room, &phone).await;
    let stream = window.open(&mut room, &new(Id::new())).await;
    did(shells);
    room.is_slow = true;
    for text in ["one ", "two ", "three"] {
        window.desk.send(stream, text.as_bytes());
        window.go(&mut room).await;
    }
    // The next goes in once the first is through, and all that waited with it.
    assert_eq!(did(shells), ["type one "]);
    room.go_on().await;
    window.go(&mut room).await;
    assert_eq!(did(shells), ["type two three"]);
}

#[tokio::test]
async fn what_arrived_goes_in_also_when_whoever_typed_it_is_gone() {
    let (mut room, phone) = (Room::new(), Phone::new(DeviceKind::Phone));
    let engine = terminals(&room);
    let shells = engine.terminals();
    let own = shell(Id::new());
    shells.is_there(own.clone());
    let mut window = allowed(&mut room, &phone).await;
    let stream = window.open(&mut room, &known(own.id, None)).await;
    did(shells);
    room.is_slow = true;
    for text in ["one ", "two ", "three"] {
        window.desk.send(stream, text.as_bytes());
        window.go(&mut room).await;
    }
    room.host.closed(window.conn, room.now);
    room.settle().await;
    assert_eq!(did(shells), ["type one ", "leave", "type two three"]);
    // The same where it was still being opened.
    let mut window = window_again(&mut room, &phone).await;
    let id = Id::new();
    let stream = window.open(&mut room, &new(id)).await;
    window.desk.send(stream, b"ls\r");
    window.go(&mut room).await;
    room.host.closed(window.conn, room.now);
    room.go_on().await;
    assert_eq!(did(shells), ["open 90x30", "type ls\r"]);
    // What isn't in when the person takes the yes back stays out, though the streams that brought it are closed for long.
    assert_eq!(shells.typed_that_counts(), 3);
    room.host.grant(phone.identity.id(), Grants::NONE, room.now);
    assert_eq!(shells.typed_that_counts(), 0);
    // A new yes doesn't bring it back.
    room.host.grant(phone.identity.id(), TERMINAL, room.now);
    assert_eq!(shells.typed_that_counts(), 0);
}

#[tokio::test]
async fn one_that_is_closed_while_it_opens_doesnt_stay() {
    let (mut room, phone) = (Room::new(), Phone::new(DeviceKind::Phone));
    let engine = terminals(&room);
    let shells = engine.terminals();
    let mut window = allowed(&mut room, &phone).await;
    let id = Id::new();
    room.is_slow = true;
    shells.state().is_unlisted = true;
    let stream = window.open(&mut room, &new(id)).await;
    window.desk.end(stream, BytesProblem::Lost);
    // On a stream of its own, as another machine does it.
    let closer = window.open(&mut room, &known(id, None)).await;
    window.desk.say(closer, &TerminalWord::Close {});
    window.go(&mut room).await;
    assert!(window.desk.is_open(closer), "it waits until that is there");
    shells.state().is_unlisted = false;
    room.go_on().await;
    window.go(&mut room).await;
    assert_eq!(did(shells).iter().filter(|did| *did == "close").count(), 1);
    assert_eq!(shells.state().shells.len(), 0);
}

#[tokio::test]
async fn an_end_that_nobody_heard_of_is_noticed() {
    let (mut room, phone) = (Room::new(), Phone::new(DeviceKind::Phone));
    let engine = terminals(&room);
    let shells = engine.terminals();
    let mut window = allowed(&mut room, &phone).await;
    let id = Id::new();
    window.open(&mut room, &new(id)).await;
    shells.write(id, b"bye");
    shells.end(id, 0);
    shells.state().changes = [super::fake::missed()].into();
    room.settle().await;
    window.go(&mut room).await;
    let heard = window.heard.clone();
    assert_eq!(window.text(), "bye");
    window.heard = heard;
    let last = window.words().pop();
    assert_eq!(last, Some(TerminalWord::Ended { code: None }));
}

/// Its other line, over SSH, goes on.
#[tokio::test]
async fn a_device_that_is_let_in_anew_has_no_terminal_any_more() {
    let (mut room, phone) = (Room::new(), Phone::new(DeviceKind::Phone));
    let engine = terminals(&room);
    let shells = engine.terminals();
    let mut window = allowed(&mut room, &phone).await;
    window.open(&mut room, &new(Id::new())).await;
    room.host.gate.set_looking(true);
    let direct = room.come_in_by(directly(), &phone).await;
    let again = aere_wire::line(&Asked::AskAgain {});
    room.line(direct, &again).await;
    let conn = room.open(directly());
    let code = room.greet(conn, &phone).await.expect("not refused");
    assert_eq!(shells.state().shells.len(), 1);
    assert!(room.host.answer(true, &code.expect("digits"), room.now));
    room.settle().await;
    window.go(&mut room).await;
    assert_eq!(shells.state().shells.len(), 0);
    assert_eq!(window.desk.count(), 0);
    assert!(!room.host.gate.grants(phone.identity.id()).terminal);
}

#[tokio::test]
async fn what_is_said_while_it_opens_isnt_lost() {
    let (mut room, phone) = (Room::new(), Phone::new(DeviceKind::Phone));
    let engine = terminals(&room);
    let shells = engine.terminals();
    let mut window = allowed(&mut room, &phone).await;
    room.is_slow = true;
    let id = Id::new();
    let stream = window.open(&mut room, &new(id)).await;
    window.desk.send(stream, b"ls\r");
    let size = TerminalSize::new(50, 20);
    window.desk.say(stream, &TerminalWord::Size { size });
    window.go(&mut room).await;
    room.go_on().await;
    assert_eq!(did(shells), ["open 90x30", "use 50x20", "type ls\r"]);

    // Taken back in that moment.
    room.is_slow = true;
    window.open(&mut room, &new(Id::new())).await;
    let none = Grants::NONE;
    room.host.grant(phone.identity.id(), none, room.now);
    room.go_on().await;
    assert_eq!(shells.state().shells.len(), 0);
    window.go(&mut room).await;
    assert_eq!(window.desk.count(), 0);
}

#[tokio::test]
async fn taking_it_back_ends_what_is_open_and_what_it_opened() {
    let (mut room, phone) = (Room::new(), Phone::new(DeviceKind::Phone));
    let engine = terminals(&room);
    let shells = engine.terminals();
    let own = shell(Id::new());
    shells.is_there(own.clone());
    let mut window = allowed(&mut room, &phone).await;
    let stream = window.open(&mut room, &known(own.id, None)).await;
    window.open(&mut room, &new(Id::new())).await;
    window.heard();
    did(shells);
    room.host.grant(phone.identity.id(), Grants::NONE, room.now);
    room.settle().await;
    // Something it said before it heard.
    window.desk.send(stream, b"rm -rf /\r");
    window.go(&mut room).await;
    assert!(did(shells).iter().all(|did| !did.starts_with("type")));
    let ends = window.heard().into_iter();
    let ends = ends.filter(|heard| matches!(heard, Heard::Ended(_)));
    let no = Heard::Ended(Some(BytesProblem::NotAllowed));
    assert_eq!(ends.collect::<Vec<_>>(), [no.clone(), no]);
    let left: Vec<_> = shells.all_ids();
    assert_eq!(left, [own.id], "the person's own goes on");
    assert_eq!(window.lists.last(), Some(&Vec::new()));
    assert_eq!(window.grants.last().map(|it| it.grants), Some(Grants::NONE));
}

#[tokio::test]
async fn whoever_is_removed_or_sent_away_leaves_no_shell() {
    for is_removed in [true, false] {
        let (mut room, phone) = (Room::new(), Phone::new(DeviceKind::Phone));
        let engine = terminals(&room);
        let shells = engine.terminals();
        let mut window = allowed(&mut room, &phone).await;
        window.open(&mut room, &new(Id::new())).await;
        // Its line is gone, and its terminal goes on.
        room.host.closed(window.conn, room.now);
        room.settle().await;
        assert_eq!(shells.state().shells.len(), 1);
        let mut window = window_again(&mut room, &phone).await;
        assert_eq!(window.lists.pop().map(|list| list.len()), Some(1));
        if is_removed {
            room.host.remove(phone.identity.id(), room.now);
        } else {
            room.host.share(false, room.now);
        }
        room.settle().await;
        assert_eq!(shells.state().shells.len(), 0);
        let events = room.events(window.conn);
        assert!(matches!(
            events.last(),
            Some(Event::Ended {
                why: Ending::Removed | Ending::SharingOff
            })
        ));
        // Off it stays allowed, and removed it doesn't come back with it.
        room.host.share(true, room.now);
        assert_eq!(
            room.host.gate.grants(phone.identity.id()).terminal,
            !is_removed
        );
    }
}

async fn window_again(room: &mut Room, phone: &Phone) -> Window {
    window(room, phone).await
}

#[tokio::test]
async fn it_asks_and_the_person_here_says_yes_or_no() {
    let (mut room, phone) = (Room::new(), Phone::new(DeviceKind::Phone));
    let mut window = window(&mut room, &phone).await;
    assert!(
        room.press(window.conn, &ask("a", GrantAsk::Look))
            .await
            .is_some()
    );
    assert_eq!(room.host.wish(), None);
    room.line(window.conn, &aere_wire::line(&ask("b", GrantAsk::Terminal)))
        .await;
    window.go(&mut room).await;
    let asking = window.grants.last().and_then(|state| state.asking);
    assert_eq!(asking, Some(GrantAsk::Terminal));
    assert_eq!(room.host.wish(), Some(&wish(&phone)));
    // For another one than is on the card now.
    let other = wish(&Phone::new(DeviceKind::Phone));
    assert!(!room.host.answer_wish(&other, Some(TERMINAL), room.now));
    assert!(
        room.host
            .answer_wish(&wish(&phone), Some(TERMINAL), room.now)
    );
    room.settle().await;
    window.go(&mut room).await;
    let state = window.grants.last().expect("a state");
    assert_eq!((state.grants, state.asking), (TERMINAL, None));
    assert_eq!(window.lists.len(), 1);
    // It has it: nobody is asked again.
    let again = room.press(window.conn, &ask("c", GrantAsk::Terminal)).await;
    assert_eq!((again, room.host.wish()), (None, None));
}

#[tokio::test]
async fn one_that_goes_on_asking_isnt_shown_again_and_again() {
    let (mut room, phone) = (Room::new(), Phone::new(DeviceKind::Phone));
    let mut window = window(&mut room, &phone).await;
    let mut count = 0;
    let mut press = || {
        count += 1;
        ask(&count.to_string(), GrantAsk::Terminal)
    };
    // The second no is that nobody answers, the third an Allow with nothing picked.
    for (pause, answer) in [(10, Some(None)), (20, None), (40, Some(Some(Grants::NONE)))] {
        assert_eq!(room.press(window.conn, &press()).await, None);
        match answer {
            Some(picked) => {
                assert!(room.host.answer_wish(&wish(&phone), picked, room.now));
                room.settle().await;
            }
            None => room.wait(Duration::from_secs(300)).await,
        }
        window.go(&mut room).await;
        assert_eq!(room.host.wish(), None);
        let said_no = window.grants.last().and_then(|state| state.said_no);
        assert_eq!(said_no, Some(GrantAsk::Terminal));
        room.wait(Duration::from_secs(pause - 1)).await;
        assert!(room.press(window.conn, &press()).await.is_some());
        assert_eq!(room.host.wish(), None);
        room.wait(SECOND).await;
    }
    // From here on only in Settings.
    room.wait(Duration::from_secs(10_000)).await;
    let why = room.press(window.conn, &press()).await.expect("no");
    assert!(why.contains("Settings"), "{why}");
    // It comes back: the no is an old one, but it may not ask all the same.
    room.host.closed(window.conn, room.now);
    let window = window_again(&mut room, &phone).await;
    let said_no = window.grants.last().and_then(|state| state.said_no);
    assert_eq!(said_no, None);
    assert!(room.press(window.conn, &press()).await.is_some());
    // Settings: on and off again. Now it may ask.
    for grants in [TERMINAL, Grants::NONE] {
        assert!(room.host.grant(phone.identity.id(), grants, room.now));
    }
    assert_eq!(room.press(window.conn, &press()).await, None);
}

/// It says that it wants none of it any more, and asks once more: the no still counts, and so does a question that it takes back.
#[tokio::test]
async fn giving_it_back_doesnt_wipe_out_a_no() {
    let (mut room, laptop) = (Room::new(), Phone::new(DeviceKind::Mac));
    let window = window(&mut room, &laptop).await;
    let asks = |id| ask(id, GrantAsk::Terminal);
    let gives_back = aere_wire::line(&Asked::ForgetMe {});
    assert_eq!(room.press(window.conn, &asks("a")).await, None);
    assert!(room.host.answer_wish(&wish(&laptop), None, room.now));
    room.line(window.conn, &gives_back).await;
    assert!(room.press(window.conn, &asks("b")).await.is_some());
    assert_eq!(room.host.wish(), None);
    room.wait(Duration::from_secs(10)).await;
    assert_eq!(room.press(window.conn, &asks("c")).await, None);
    room.line(window.conn, &gives_back).await;
    assert_eq!(room.host.wish(), None);
    assert!(room.press(window.conn, &asks("d")).await.is_some());
}

#[tokio::test]
async fn one_question_at_a_time() {
    let (mut room, phone) = (Room::new(), Phone::new(DeviceKind::Phone));
    let laptop = Phone::new(DeviceKind::Mac);
    let first = window(&mut room, &phone).await;
    let second = window(&mut room, &laptop).await;
    let asks = |id| ask(id, GrantAsk::Terminal);
    assert_eq!(room.press(first.conn, &asks("a")).await, None);
    assert!(room.press(second.conn, &asks("a")).await.is_some());
    assert_eq!(room.press(first.conn, &asks("b")).await, None);
    // It leaves: the question stays, it may be back in a moment. It is removed: nobody has to answer it.
    room.host.closed(first.conn, room.now);
    room.settle().await;
    assert_eq!(room.host.wish(), Some(&wish(&phone)));
    room.host.remove(phone.identity.id(), room.now);
    room.settle().await;
    assert_eq!(room.host.wish(), None);
    assert_eq!(room.press(second.conn, &asks("b")).await, None);
    // Somebody new asks to come in: that is a question of its own, and waits for this one no longer than it has to.
    room.host.share(false, room.now);
    assert_eq!(room.host.wish(), None);
}

/// A name that a program got since shows in the list a moment later, once for all that was written until then.
#[tokio::test]
async fn the_list_says_what_runs_in_front() {
    let (mut room, phone) = (Room::new(), Phone::new(DeviceKind::Phone));
    let engine = terminals(&room);
    let shells = engine.terminals();
    let mut window = allowed(&mut room, &phone).await;
    let id = Id::new();
    window.open(&mut room, &new(id)).await;
    room.wait(SECOND).await;
    window.go(&mut room).await;
    window.lists.clear();
    {
        let mut state = shells.state();
        let one = state.find(id).expect("it runs");
        (one.shell.name, one.shell.is_busy) = ("npm".into(), true);
    }
    for _ in 0..3 {
        shells.write(id, b"built\r\n");
        room.settle().await;
    }
    window.go(&mut room).await;
    assert!(window.lists.is_empty());
    room.wait(SECOND).await;
    window.go(&mut room).await;
    assert_eq!(window.lists.len(), 1);
    assert_eq!(
        (&*window.lists[0][0].name, window.lists[0][0].is_busy),
        ("npm", true)
    );
}
