//! Streams between two of the person's machines: what arrives, who waits for whom, and that nothing gets in without the person's yes.

use aere_wire::{
    Bytes, BytesKind, BytesMessage, BytesProblem, Desk, Event, GrantAsk, GrantState, Grants, Heard,
    Id, Request, ScreenGrant, Terminal, TerminalModes, TerminalOpening, TerminalSize, TerminalWord,
    line, read,
};
use serde_json::{Value, json};

const WINDOW: usize = 128 * 1024;

/// A machine and a device of the person's, with a line between them that is as JSON as the real one.
struct Pair {
    host: Desk,
    device: Desk,
    grants: Grants,
    /// What each heard since it was asked last.
    there: Vec<(i64, Heard)>,
    here: Vec<(i64, Heard)>,
}

impl Pair {
    fn new() -> Self {
        Self {
            host: Desk::default(),
            device: Desk::default(),
            grants: Grants {
                screen: ScreenGrant::Look,
                terminal: true,
            },
            there: Vec::new(),
            here: Vec::new(),
        }
    }

    fn run(&mut self) {
        loop {
            let (to_host, to_device) = (self.device.said(), self.host.said());
            if to_host.is_empty() && to_device.is_empty() {
                break;
            }
            for (stream, message) in to_host {
                let request = Request::Stream { stream, message };
                let Some(Request::Stream { stream, message }) = read(&line(&request)) else {
                    panic!("not read");
                };
                self.host
                    .hear_opener(stream, message, |kind| self.grants.allows(kind));
            }
            for (stream, message) in to_device {
                let event = Event::Stream { stream, message };
                let Some(Event::Stream { stream, message }) = read(&line(&event)) else {
                    panic!("not read");
                };
                self.device.hear(stream, message);
            }
        }
        self.there.extend(self.host.heard());
        self.here.extend(self.device.heard());
    }

    fn open(&mut self, kind: BytesKind) -> i64 {
        let stream = self.device.open(kind, &json!({"a": 1}));
        self.run();
        let opened = self.there.pop();
        let what = r#"{"a":1}"#.to_owned();
        assert_eq!(opened, Some((stream, Heard::Opened { kind, what })));
        stream
    }

    fn there(&mut self) -> Vec<Heard> {
        let all = std::mem::take(&mut self.there);
        all.into_iter().map(|(_, heard)| heard).collect()
    }

    fn here(&mut self) -> Vec<Heard> {
        let all = std::mem::take(&mut self.here);
        all.into_iter().map(|(_, heard)| heard).collect()
    }
}

fn bytes(count: usize) -> Heard {
    Heard::Bytes(Bytes(vec![0; count]))
}

fn got(heard: &[Heard]) -> usize {
    let size = |heard: &Heard| match heard {
        Heard::Bytes(bytes) => bytes.0.len(),
        _ => 0,
    };
    heard.iter().map(size).sum()
}

#[test]
fn bytes_and_words_arrive_in_order_both_ways() {
    let mut pair = Pair::new();
    let stream = pair.open(BytesKind::Terminal);
    pair.device.send(stream, &vec![0; Desk::MAX_PIECE + 5]);
    pair.device.say(stream, &json!({"b": 2}));
    pair.device.send(stream, &[0]);
    pair.device.finish(stream);
    pair.device.send(stream, &[0]);
    pair.run();
    assert_eq!(
        pair.there(),
        [
            bytes(Desk::MAX_PIECE),
            bytes(5),
            Heard::Word(r#"{"b":2}"#.into()),
            bytes(1),
            Heard::Finished
        ]
    );
    // Each direction ends by itself.
    assert!(pair.host.is_open(stream) && pair.device.is_open(stream));
    pair.host.send(stream, b"late");
    pair.host.finish(stream);
    pair.run();
    assert_eq!(pair.there(), [Heard::Ended(None)]);
    assert_eq!(
        pair.here(),
        [
            Heard::Bytes(Bytes(b"late".to_vec())),
            Heard::Finished,
            Heard::Ended(None)
        ]
    );
    assert_eq!(pair.host.count() + pair.device.count(), 0);
}

#[test]
fn the_sender_waits_for_a_slow_reader() {
    let mut pair = Pair::new();
    let stream = pair.open(BytesKind::Terminal);
    let mut sent = 0;
    while pair.device.has_room(stream) {
        pair.device.send(stream, &[0; 10_000]);
        sent += 10_000;
    }
    assert!((WINDOW..WINDOW + 10_000).contains(&sent));
    pair.run();
    assert_eq!(got(&pair.there()), sent);
    // Kept here meanwhile, not lost and not sent.
    pair.device.send(stream, &[0; 7]);
    pair.run();
    assert!(pair.there().is_empty() && pair.here().is_empty());
    pair.host.took(stream, sent);
    pair.run();
    assert_eq!(pair.there(), [bytes(7)]);
    assert_eq!(pair.here(), [Heard::Room]);
    // More than there was counts as what there was.
    pair.host.took(stream, 1_000_000);
    pair.host.took(stream, 1);
    pair.run();
    assert!(pair.device.has_room(stream));
    assert!(pair.host.is_open(stream));
}

#[test]
fn many_streams_share_the_line_and_none_is_shut_out() {
    let mut pair = Pair::new();
    let screens = [(); 3].map(|()| pair.open(BytesKind::Screen));
    let mut sent = 0;
    for screen in screens {
        while pair.device.has_room(screen) {
            pair.device.send(screen, &[0; 30_000]);
            sent += 30_000;
        }
    }
    pair.run();
    assert!(sent < Desk::LINE_WINDOW + 3 * 30_000);
    pair.there();
    let terminal = pair.open(BytesKind::Terminal);
    assert!(
        pair.device.has_room(terminal),
        "one with nothing under way may always send a little"
    );
    pair.device.send(terminal, &[0; 10]);
    pair.run();
    assert_eq!(pair.there(), [bytes(10)]);
}

#[test]
fn whoever_does_not_wait_is_ended() {
    let mut pair = Pair::new();
    let stream = pair.open(BytesKind::Terminal);
    let piece = |size: usize| BytesMessage::Bytes {
        bytes: vec![0; size].into(),
    };
    for _ in 0..20 {
        pair.host
            .hear_opener(stream, piece(Desk::MAX_PIECE), |_| true);
    }
    pair.run();
    let refused = Heard::Ended(Some(BytesProblem::Refused));
    let there = pair.there();
    assert_eq!(there.last(), Some(&refused));
    assert!(got(&there) <= WINDOW + 2 * Desk::MAX_PIECE);
    assert_eq!(pair.here(), std::slice::from_ref(&refused));
    // Nor does one go on that says too much at once.
    let stream = pair.open(BytesKind::Terminal);
    pair.host
        .hear_opener(stream, piece(Desk::MAX_PIECE + 1), |_| true);
    assert_eq!(pair.host.heard(), [(stream, refused)]);
}

/// A device that takes nothing can't have this machine keep words for it for ever.
#[test]
fn words_for_nobody_do_not_pile_up() {
    let mut pair = Pair::new();
    let stream = pair.open(BytesKind::Terminal);
    pair.host.send(stream, &vec![0; WINDOW]);
    for number in 0..Desk::MAX_WAITING_WORDS {
        pair.host.say(stream, &number);
    }
    assert!(pair.host.is_open(stream));
    pair.host.say(stream, &0);
    assert!(!pair.host.is_open(stream));
    pair.run();
    assert!(!pair.device.is_open(stream));
    // One that is too long isn't said.
    let stream = pair.open(BytesKind::Terminal);
    pair.host.say(stream, &"a".repeat(Desk::MAX_WORD));
    pair.here();
    pair.run();
    assert!(pair.here().is_empty() && pair.host.is_open(stream));
}

#[test]
fn nothing_opens_without_a_yes_and_it_ends_with_it() {
    let mut pair = Pair::new();
    pair.grants.terminal = false;
    let not_allowed = Heard::Ended(Some(BytesProblem::NotAllowed));
    pair.device.open(BytesKind::Terminal, &json!({}));
    pair.run();
    assert_eq!(pair.here(), std::slice::from_ref(&not_allowed));
    assert!(pair.there().is_empty());

    let screen = pair.open(BytesKind::Screen);
    // It is asked at every message: whoever takes the yes back needn't tell anyone.
    pair.grants = Grants::NONE;
    pair.device.send(screen, &[1]);
    pair.run();
    assert_eq!(pair.there(), std::slice::from_ref(&not_allowed));
    assert_eq!(pair.here(), [not_allowed]);
    assert_eq!(pair.host.count(), 0);
}

#[test]
fn taking_a_yes_back_ends_what_is_open_of_that_kind_only() {
    let mut pair = Pair::new();
    let terminal = pair.open(BytesKind::Terminal);
    let screen = pair.open(BytesKind::Screen);
    pair.host
        .end_all(BytesKind::Screen, BytesProblem::NotAllowed);
    pair.run();
    let ended = Heard::Ended(Some(BytesProblem::NotAllowed));
    assert_eq!(std::mem::take(&mut pair.here), [(screen, ended)]);
    assert!(pair.device.is_open(terminal) && pair.host.is_open(terminal));
}

#[test]
fn what_is_not_known_is_refused() {
    let mut desk = Desk::default();
    let open = |kind: &str, what: String| BytesMessage::Open {
        kind: kind.into(),
        what,
    };
    let refused = BytesMessage::Shut {
        problem: Some(BytesProblem::Refused),
    };
    desk.hear_opener(1, open("teleport", "{}".into()), |_| true);
    desk.hear_opener(2, open("terminal", "a".repeat(Desk::MAX_WORD + 1)), |_| {
        true
    });
    let bytes = BytesMessage::Bytes {
        bytes: vec![1].into(),
    };
    desk.hear_opener(3, bytes, |_| true);
    assert_eq!(desk.said(), [(1, refused.clone()), (2, refused.clone())]);
    for stream in 10..=10 + Desk::MAX_STREAMS as i64 {
        desk.hear_opener(stream, open("terminal", "{}".into()), |_| true);
    }
    let last = 10 + Desk::MAX_STREAMS as i64;
    assert_eq!(desk.said(), [(last, refused)]);
    // A number that is in use already.
    desk.heard();
    desk.hear_opener(10, open("terminal", "{}".into()), |_| true);
    assert!(desk.said().is_empty() && desk.heard().is_empty());
    assert_eq!(read(br#""onFire""#), Some(BytesProblem::Lost));
}

#[test]
fn a_lost_line_ends_all_and_says_nothing() {
    let mut pair = Pair::new();
    let stream = pair.open(BytesKind::Terminal);
    pair.device.send(stream, &[1]);
    pair.device.line_ended();
    let lost = Heard::Ended(Some(BytesProblem::Lost));
    assert_eq!(pair.device.heard(), [(stream, lost)]);
    pair.device.send(stream, &[1]);
    pair.device.finish(stream);
    pair.device.fail(stream, BytesProblem::Lost);
    assert!(pair.device.said().is_empty() && pair.device.heard().is_empty());
}

#[test]
fn a_yes_is_for_one_thing_only() {
    let look = Grants {
        screen: ScreenGrant::Look,
        terminal: false,
    };
    assert!(look.has(GrantAsk::Look) && !look.has(GrantAsk::Control));
    assert!(!look.has(GrantAsk::Terminal) && !look.allows(BytesKind::Terminal));
    assert!(
        BytesKind::ALL
            .iter()
            .all(|kind| !Grants::NONE.allows(*kind))
    );
    assert_eq!(Grants::default(), Grants::NONE);
    // What a newer Aere says is no yes.
    let newer: Option<Grants> = read(br#"{"screen":"everything","terminal":false}"#);
    assert_eq!(newer, Some(Grants::NONE));
}

/// As the Mac's own types are written (`RemoteWire`, `RemoteTerminal` in aere-browser).
#[test]
fn the_lines_are_those_of_the_mac() {
    fn both_ways<
        T: serde::Serialize + serde::de::DeserializeOwned + PartialEq + std::fmt::Debug,
    >(
        value: T,
        written: Value,
    ) {
        assert_eq!(serde_json::to_value(&value).unwrap(), written);
        assert_eq!(serde_json::from_value::<T>(written).unwrap(), value);
    }
    let stream = |message| Request::Stream { stream: 1, message };
    let on_line = |message: Value| json!({"stream": {"_0": 1, "_1": message}});
    let (kind, what) = ("terminal".to_owned(), "{}".to_owned());
    both_ways(
        stream(BytesMessage::Open { kind, what }),
        on_line(json!({"open": {"kind": "terminal", "what": "{}"}})),
    );
    let bytes = b"ls\r".to_vec().into();
    both_ways(
        stream(BytesMessage::Bytes { bytes }),
        on_line(json!({"bytes": {"_0": "bHMN"}})),
    );
    both_ways(
        stream(BytesMessage::Word { word: "1".into() }),
        on_line(json!({"word": {"_0": "1"}})),
    );
    both_ways(
        stream(BytesMessage::Took { count: 7 }),
        on_line(json!({"took": {"_0": 7}})),
    );
    both_ways(
        stream(BytesMessage::Shut { problem: None }),
        on_line(json!({"shut": {}})),
    );
    let problem = Some(BytesProblem::NothingThere);
    let message = BytesMessage::Shut { problem };
    both_ways(
        Event::Stream { stream: 1, message },
        on_line(json!({"shut": {"problem": "nothingThere"}})),
    );
    both_ways(
        Request::AskGrant {
            id: "a".into(),
            ask: GrantAsk::Terminal,
        },
        json!({"askGrant": {"id": "a", "_1": "terminal"}}),
    );
    let state = GrantState {
        grants: Grants {
            screen: ScreenGrant::Off,
            terminal: true,
        },
        offers: vec!["terminal".into()],
        asking: None,
        said_no: Some(GrantAsk::Terminal),
        work: None,
    };
    assert!(state.offers(BytesKind::Terminal) && !state.offers(BytesKind::Screen));
    both_ways(
        Event::Grants { state },
        json!({"grants": {"_0": {
            "grants": {"screen": "off", "terminal": true}, "offers": ["terminal"], "saidNo": "terminal",
        }}}),
    );
    let id: Id = "AB12CD34-0000-4000-8000-00000000000A".parse().unwrap();
    let terminal = Terminal {
        id,
        name: "zsh".into(),
        folder: "~/code".into(),
        chat: None,
        project: Some(id),
        began: 5.5,
        is_busy: false,
    };
    both_ways(
        Event::Terminals {
            terminals: vec![terminal.clone()],
        },
        json!({"terminals": {"_0": [{
            "id": id.to_string(), "name": "zsh", "folder": "~/code", "project": id.to_string(), "began": 5.5, "isBusy": false,
        }]}}),
    );
    assert_eq!(Terminal::list(vec![terminal.clone(), terminal]).len(), 1);
    let size = TerminalSize::new(80, 24);
    both_ways(
        TerminalOpening {
            terminal: id,
            chat: Some(id),
            project: None,
            is_known: true,
            size,
            have: Some(9),
        },
        json!({
            "terminal": id.to_string(), "chat": id.to_string(), "isKnown": true, "size": {"columns": 80, "rows": 24}, "have": 9,
        }),
    );
    for (word, written) in [
        (
            TerminalWord::Size { size },
            json!({"size": {"_0": {"columns": 80, "rows": 24}}}),
        ),
        (TerminalWord::Close {}, json!({"close": {}})),
        (
            TerminalWord::From {
                place: 5,
                modes: "m".into(),
                live: 8,
            },
            json!({"from": {"_0": 5, "modes": "m", "live": 8}}),
        ),
        (
            TerminalWord::InUse { is_in_use: false },
            json!({"inUse": {"_0": false}}),
        ),
        (
            TerminalWord::Ended { code: Some(130) },
            json!({"ended": {"code": 130}}),
        ),
        (TerminalWord::Ended { code: None }, json!({"ended": {}})),
    ] {
        both_ways(word, written);
    }
}

/// What the person types may be a password.
#[test]
fn what_is_typed_is_never_printed() {
    let bytes = b"hunter2".to_vec().into();
    let message = BytesMessage::Bytes { bytes };
    let word = BytesMessage::Word {
        word: "hunter2".into(),
    };
    let request = Request::Stream {
        stream: 1,
        message: message.clone(),
    };
    let printed = format!("{message:?} {word:?} {request:?}");
    assert!(!printed.contains("hunter2") && !printed.contains("aHVudGVyMg"));
}

#[test]
fn a_size_is_one_that_a_program_can_work_with() {
    let of = |columns, rows| TerminalSize { columns, rows }.bounded();
    assert_eq!(of(80, 24), (80, 24));
    assert_eq!(of(-1, i64::MIN), (10, 3));
    assert_eq!(of(i64::MAX, 100_000), (1_000, 500));
}

#[test]
fn a_screen_from_the_middle_knows_the_switches() {
    let mut modes = TerminalModes::default();
    // In two parts, as they may come.
    modes.read(b"\x1b[?1049h\x1b[?25l\x1b[?20");
    modes.read(b"04;1h\x1b[?9999h\x1b[31mtext\x1b\x1b[?7l\x1b[?7h");
    assert_eq!(
        modes.text(),
        "\u{1B}[?1h\u{1B}[?7h\u{1B}[?25l\u{1B}[?1049h\u{1B}[?2004h"
    );
    // Numbers without an end take no memory.
    modes.read(format!("\x1b[?{}h", "9;".repeat(100_000)).as_bytes());
    modes.read(format!("\x1b[?{}h", "9".repeat(100_000)).as_bytes());
    modes.read(b"\x1bc");
    assert_eq!(modes.text(), "");
}

/// An older Aere says nothing of it, and what a newer one says that isn't known is a no.
#[test]
fn agents_work_there_unless_it_says_never() {
    let read = |work: &str| {
        let line = format!(
            r#"{{"grants":{{"screen":"off","terminal":false}},"offers":["terminal"]{work}}}"#
        );
        serde_json::from_str::<GrantState>(&line).expect("it is read")
    };
    for (work, may) in [
        ("", false),
        (r#","work":{"rule":"ask","user":"sam"}"#, true),
        (r#","work":{"rule":"always","user":"sam"}"#, true),
        (r#","work":{"rule":"never","user":"sam"}"#, false),
        (r#","work":{"rule":"on mondays","user":"sam"}"#, false),
    ] {
        let state = read(work);
        assert_eq!(state.may_open(BytesKind::Ssh), may, "{work}");
        assert!(!state.may_open(BytesKind::Terminal));
    }
    let none = serde_json::to_string(&read("")).expect("text");
    assert!(!none.contains("work"));
}
