//! A terminal of one machine on a screen of the other: seen from the one whose person looks at it.

use aere_wire::{BytesProblem, GrantAsk, Grants, Id, ScreenGrant};
use loft_protocol::{
    MachineAct, MachineTerminals, TerminalLook, TerminalOver, TerminalThereAct, TerminalTold,
};

use super::super::fake::{CHAT, Fake, shell};
use super::*;
use crate::chat::wire_id;
use crate::host::Wish;

const TERMINAL: Grants = Grants {
    screen: ScreenGrant::Off,
    terminal: true,
};

/// Nothing is old, and nobody else uses it.
#[derive(Debug, Default, PartialEq, Eq)]
struct Seen {
    resets: usize,
    old: String,
    new: String,
    /// The last that was said of it.
    is_in_use: Option<bool>,
    size: Option<(u16, u16)>,
    ended: Option<Option<i32>>,
    over: Option<TerminalOver>,
}

fn look(machine: &str, view: &str, terminal: Id) -> TerminalLook {
    TerminalLook {
        machine: machine.into(),
        view: view.into(),
        terminal: terminal.to_string(),
        chat: Some(wire_id(CHAT).to_string()),
        project: None,
        is_known: false,
        is_back: false,
        cols: 90,
        rows: 30,
    }
}

fn typed(text: &str) -> TerminalThereAct {
    let data = text.as_bytes().to_vec().into();
    TerminalThereAct::Type { data }
}

fn answer(text: &str) -> TerminalThereAct {
    let data = text.as_bytes().to_vec().into();
    TerminalThereAct::Answer { data }
}

/// The first of the two is where the person is, the second has the terminals.
impl Two {
    async fn with_a_yes() -> Self {
        let mut two = Self::connected().await;
        two.grant(TERMINAL).await;
        two
    }

    async fn grant(&mut self, grants: Grants) {
        let here = self.id(0);
        let there = &mut self.all[1].room;
        assert!(there.host.grant(&here, grants, there.now));
        self.settle().await;
    }

    fn engine(&self) -> Arc<Fake> {
        self.all[1].room.engine.clone()
    }

    async fn show(&mut self, viewer: u64, look: TerminalLook) {
        let one = &mut self.all[0];
        let wake = Arc::new(Notify::new());
        one.others.look(viewer, look, wake, one.room.now.steady);
        self.settle().await;
    }

    fn told(&mut self, viewer: u64) -> Seen {
        let mut seen = Seen::default();
        for told in self.all[0].others.tell_terminal(viewer) {
            match told {
                TerminalTold::Reset => {
                    assert!(seen.old.is_empty() && seen.new.is_empty(), "it is first");
                    seen.resets += 1;
                }
                TerminalTold::Bytes { data, is_old } => {
                    let text = std::str::from_utf8(&data.0).expect("text");
                    match is_old {
                        true => seen.old += text,
                        false => seen.new += text,
                    }
                }
                TerminalTold::Size { cols, rows } => seen.size = Some((cols, rows)),
                TerminalTold::InUse { is } => seen.is_in_use = Some(is),
                TerminalTold::Ended { code } => seen.ended = Some(code),
                TerminalTold::Over { why } => seen.over = Some(why),
            }
        }
        seen
    }

    async fn use_it(&mut self, view: &str, act: TerminalThereAct) -> bool {
        let is_there = self.all[0].others.use_terminal(view, act);
        self.settle().await;
        is_there
    }

    async fn write(&mut self, id: Id, text: &str) {
        self.engine().terminals().write(id, text.as_bytes());
        self.settle().await;
    }

    fn did(&self) -> Vec<String> {
        self.engine().terminals().did()
    }

    fn terminals(&self) -> MachineTerminals {
        self.seen(0, &[HERE]).terminals.expect("it said so")
    }

    /// The line goes, and that machine stays away for so long.
    pub(super) async fn lose(&mut self, seconds: u64) {
        self.is_near = false;
        self.break_lines();
        self.wait(seconds).await;
    }

    pub(super) async fn come_back(&mut self) {
        self.is_near = true;
        self.wait(70).await;
        assert_eq!(self.state(0), Some(DoorMachineState::On));
    }
}

#[tokio::test]
async fn without_their_yes_nothing_opens_and_nothing_is_known() {
    let mut two = Two::connected().await;
    two.engine().terminals().is_there(shell(Id::new()));
    two.settle().await;
    let none = MachineTerminals {
        is_offered: true,
        ..MachineTerminals::default()
    };
    assert_eq!(two.terminals(), none);
    let there = two.id(1);
    two.show(1, look(&there, "one", Id::new())).await;
    assert!(!two.use_it("one", typed("rm\r")).await);
    two.wait(5).await;
    assert_eq!((two.told(1), two.did()), (Seen::default(), vec![]));

    // They are asked, and the one that waits opens with the yes.
    assert_eq!(
        two.does(0, MachineAct::AskTerminal).await,
        Some(Ok(Came::Done))
    );
    assert!(two.terminals().is_asking);
    let wish = Wish {
        device: two.id(0),
        ask: GrantAsk::Terminal,
    };
    let host = &mut two.all[1].room;
    assert!(host.host.answer_wish(&wish, None, host.now));
    two.settle().await;
    let state = two.terminals();
    assert!(state.said_no && !state.is_asking && !state.is_allowed);
    assert_eq!(two.did(), [] as [&str; 0]);
    two.grant(TERMINAL).await;
    assert_eq!(two.did(), ["open 90x30", "use 90x30"]);
    let state = two.terminals();
    assert!(state.is_allowed && !state.said_no);
    assert_eq!(state.all.len(), 2);
}

#[tokio::test]
async fn one_is_opened_used_and_closed_there() {
    let mut two = Two::with_a_yes().await;
    let (there, id) = (two.id(1), Id::new());
    two.show(1, look(&there, "one", id)).await;
    assert_eq!(two.did(), ["open 90x30", "use 90x30"]);
    let first = two.told(1);
    assert_eq!((first.resets, first.is_in_use), (1, Some(true)));
    let all = two.terminals().all;
    assert_eq!(all.len(), 1);
    assert_eq!((&all[0].id, &*all[0].name), (&id.to_string(), "zsh"));
    assert_eq!(all[0].chat, Some(wire_id(CHAT).to_string()));

    two.write(id, "$ ").await;
    assert_eq!(two.told(1).new, "$ ");
    let size = TerminalThereAct::Size {
        cols: 100,
        rows: 40,
    };
    assert!(two.use_it("one", typed("ls\r")).await);
    assert!(two.use_it("one", size).await);
    assert!(two.use_it("one", answer("\u{1B}[?6c")).await);
    assert_eq!(
        two.did(),
        ["type ls\r", "use 100x40", "type \u{1B}[?6c"],
        "in this order"
    );
    assert!(!two.use_it("another", typed("no")).await);

    let close = MachineAct::CloseTerminal {
        terminal: id.to_string(),
    };
    assert_eq!(two.does(0, close).await, Some(Ok(Came::Done)));
    assert!(two.engine().terminals().all_ids().is_empty());
    assert!(two.terminals().all.is_empty());
    assert!(!two.use_it("one", typed("no")).await);
    assert!(two.did().iter().all(|did| !did.starts_with("type")));
}

#[tokio::test]
async fn a_shell_that_ends_says_so_once() {
    let mut two = Two::with_a_yes().await;
    let (there, id) = (two.id(1), Id::new());
    two.show(1, look(&there, "one", id)).await;
    two.write(id, "bye").await;
    two.engine().terminals().end(id, 3);
    two.wait(1).await;
    let seen = two.told(1);
    assert_eq!((&*seen.new, seen.ended), ("bye", Some(Some(3))));
    two.lose(10).await;
    two.come_back().await;
    let again = two.told(1);
    assert_eq!((again.ended, again.over, again.resets), (None, None, 0));
    let opened = two.did();
    let opened = opened.iter().filter(|did| did.starts_with("open"));
    assert_eq!(opened.count(), 1);
}

#[tokio::test]
async fn it_goes_on_where_it_was_once_the_line_is_back() {
    let mut two = Two::with_a_yes().await;
    let (there, id) = (two.id(1), Id::new());
    two.show(1, look(&there, "one", id)).await;
    two.write(id, "one ").await;
    assert_eq!(two.told(1).new, "one ");
    two.did();
    two.lose(5).await;
    // What is typed now isn't typed into whatever is there later.
    assert!(!two.use_it("one", typed("rm\r")).await);
    two.engine().terminals().write(id, b"two ");
    two.come_back().await;
    two.write(id, "three").await;
    let seen = two.told(1);
    assert_eq!((seen.resets, &*seen.old, &*seen.new), (0, "two ", "three"));
    let did = two.did();
    let anew = |did: &String| did.starts_with("open") || did.starts_with("type");
    assert!(!did.iter().any(anew), "{did:?}");
    assert_eq!(two.engine().terminals().all_ids(), [id]);
}

/// The person sat down at that machine meanwhile. What comes back by itself there takes nothing out of their hands.
#[tokio::test]
async fn what_comes_back_by_itself_takes_it_from_nobody() {
    for is_new_window in [false, true] {
        let mut two = Two::with_a_yes().await;
        let (there, id) = (two.id(1), Id::new());
        two.show(1, look(&there, "one", id)).await;
        two.lose(5).await;
        let engine = two.engine();
        {
            let mut state = engine.terminals().state();
            let shell = &mut state.find(id).expect("it runs").shell;
            (shell.is_used_here, shell.size) = (true, (120, 40));
        }
        if is_new_window {
            two.all[0].others.leave_terminal(1);
            let again = TerminalLook {
                is_known: true,
                is_back: true,
                ..look(&there, "one", id)
            };
            two.show(2, again).await;
        }
        let viewer = if is_new_window { 2 } else { 1 };
        two.told(viewer);
        two.did();
        two.come_back().await;
        two.write(id, "\u{1B}[c").await;
        let seen = two.told(viewer);
        assert_eq!((seen.is_in_use, seen.size), (Some(false), Some((120, 40))));
        two.use_it("one", answer("no")).await;
        assert_eq!(two.did(), [] as [&str; 0]);
        // The person goes on here.
        let (cols, rows) = (90, 30);
        two.use_it("one", TerminalThereAct::Size { cols, rows })
            .await;
        assert_eq!(two.told(viewer).is_in_use, Some(true));
        two.use_it("one", answer("yes")).await;
        assert_eq!(two.did(), ["use 90x30", "type yes"]);
    }
}

/// Everything it wrote is more than what is kept there.
#[tokio::test]
async fn one_that_wrote_too_much_meanwhile_begins_anew() {
    let mut two = Two::with_a_yes().await;
    let (there, id) = (two.id(1), Id::new());
    two.show(1, look(&there, "one", id)).await;
    two.write(id, "one ").await;
    two.told(1);
    two.lose(5).await;
    two.engine().terminals().write(id, b"two three");
    let engine = two.engine();
    engine
        .terminals()
        .state()
        .find(id)
        .expect("it is there")
        .start = 8;
    two.come_back().await;
    let seen = two.told(1);
    assert_eq!((seen.resets, &*seen.new), (1, ""));
    assert_eq!(seen.old, "\u{1B}[?1049hthree");
}

/// The lesson of the iPhone: the last one is closed right before the phone locks, and nothing opens at the next unlock.
#[tokio::test]
async fn closing_one_while_the_line_is_gone_closes_it_later_and_opens_none() {
    for is_listed in [true, false] {
        let mut two = Two::with_a_yes().await;
        let (there, id) = (two.id(1), Id::new());
        if is_listed {
            two.show(1, look(&there, "one", id)).await;
        } else {
            // The line goes in the moment it opens: nobody here knows whether it did.
            let one = &mut two.all[0];
            let wake = Arc::new(Notify::new());
            let now = one.room.now.steady;
            one.others.look(1, look(&there, "one", id), wake, now);
            two.go_on(0).await;
            two.pass_on();
            two.go_on(1).await;
        }
        assert_eq!(two.did()[0], "open 90x30");
        two.lose(5).await;
        let close = MachineAct::CloseTerminal {
            terminal: id.to_string(),
        };
        assert_eq!(
            two.does(0, close).await,
            Some(Ok(Came::Done)),
            "{is_listed}"
        );
        two.all[0].others.leave_terminal(1);
        assert_eq!(two.engine().terminals().all_ids(), [id]);
        assert!(two.did().iter().all(|did| did != "close"));
        two.come_back().await;
        assert!(two.engine().terminals().all_ids().is_empty(), "{is_listed}");
        let did = two.did();
        assert!(did.contains(&"close".to_owned()), "{did:?}");
        assert!(!did.iter().any(|did| did.starts_with("open")), "{did:?}");
        assert!(two.terminals().all.is_empty());
    }
}

#[tokio::test]
async fn one_that_was_closed_there_meanwhile_is_gone_and_not_made_anew() {
    let mut two = Two::with_a_yes().await;
    let (there, id) = (two.id(1), Id::new());
    two.show(1, look(&there, "one", id)).await;
    two.lose(5).await;
    let engine = two.engine();
    engine.terminals().end(id, 0);
    engine.terminals().state().shells.clear();
    two.did();
    two.come_back().await;
    assert_eq!(two.told(1).over, Some(TerminalOver::Gone));
    assert_eq!(two.did(), [] as [&str; 0]);
}

/// A program that asks its terminal something gets one answer: from where it is used, and only while it waits.
#[tokio::test]
async fn only_the_one_in_use_answers_a_program() {
    let mut two = Two::with_a_yes().await;
    let (there, id) = (two.id(1), Id::new());
    two.show(1, look(&there, "one", id)).await;
    let second = TerminalLook {
        is_known: true,
        cols: 60,
        ..look(&there, "two", id)
    };
    two.write(id, "\u{1B}[c").await;
    two.show(2, second).await;
    // It wasn't there when that was asked.
    let (first, second) = (two.told(1), two.told(2));
    assert_eq!(
        (first.is_in_use, second.is_in_use),
        (Some(false), Some(true))
    );
    assert_eq!((&*second.old, &*second.new), ("\u{1B}[c", ""));
    assert_eq!(first.size, Some((60, 30)));
    two.did();
    two.use_it("one", answer("first")).await;
    two.use_it("two", answer("second")).await;
    assert_eq!(two.did(), ["type second"]);
    // Who works in it has it.
    let size = TerminalThereAct::Size { cols: 90, rows: 30 };
    two.use_it("one", size).await;
    two.use_it("two", answer("second")).await;
    two.use_it("one", answer("first")).await;
    assert_eq!(two.did(), ["use 90x30", "type first"]);
    assert_eq!(two.told(2).is_in_use, Some(false));
}

#[tokio::test]
async fn a_yes_that_is_taken_back_ends_it() {
    let mut two = Two::with_a_yes().await;
    let (there, id) = (two.id(1), Id::new());
    let own = shell(Id::new());
    two.engine().terminals().is_there(own.clone());
    two.show(1, look(&there, "one", id)).await;
    let known = TerminalLook {
        is_known: true,
        ..look(&there, "own", own.id)
    };
    two.show(2, known).await;
    two.did();
    two.grant(Grants::NONE).await;
    let state = two.terminals();
    assert!(!state.is_allowed && state.all.is_empty());
    two.write(own.id, "secret").await;
    two.wait(120).await;
    assert!(!two.use_it("one", typed("rm\r")).await);
    assert!(!two.use_it("own", typed("rm\r")).await);
    assert_eq!(two.told(2).new, "");
    // The person there keeps theirs.
    assert_eq!(two.engine().terminals().all_ids(), [own.id]);
    let did = two.did();
    assert!(
        did.iter().all(|did| did == "close" || did == "leave"),
        "{did:?}"
    );
}

#[tokio::test]
async fn one_that_doesnt_open_says_why_and_isnt_tried_again() {
    let cases = [
        (BytesProblem::TooMany, TerminalOver::TooMany),
        (BytesProblem::Refused, TerminalOver::Refused),
    ];
    for (problem, over) in cases {
        let mut two = Two::with_a_yes().await;
        two.engine().terminals().state().refuses = Some(problem);
        let there = two.id(1);
        two.show(1, look(&there, "one", Id::new())).await;
        assert_eq!(two.told(1).over, Some(over));
        two.did();
        two.wait(120).await;
        assert_eq!(two.did(), [] as [&str; 0]);
    }
    // Nor one that no window can mean.
    let mut two = Two::with_a_yes().await;
    let there = two.id(1);
    let broken = TerminalLook {
        terminal: "../etc".into(),
        ..look(&there, "one", Id::new())
    };
    two.show(1, broken).await;
    two.show(2, look("nobody", "two", Id::new())).await;
    for viewer in [1, 2] {
        assert_eq!(two.told(viewer).over, Some(TerminalOver::Refused));
    }
    assert_eq!(two.did(), [] as [&str; 0]);
}

/// A window that doesn't look holds that machine up, not this one's memory.
#[tokio::test]
async fn nobody_looks_and_the_rest_stays_there() {
    let mut two = Two::with_a_yes().await;
    let (there, id) = (two.id(1), Id::new());
    two.show(1, look(&there, "one", id)).await;
    two.told(1);
    let much = 3 * aere_wire::Desk::LINE_WINDOW;
    two.write(id, &"x".repeat(much)).await;
    let mut lengths = Vec::new();
    loop {
        let seen = two.told(1);
        if seen.new.is_empty() {
            break;
        }
        lengths.push(seen.new.len());
        two.settle().await;
    }
    assert_eq!(lengths.iter().sum::<usize>(), much);
    assert!(
        lengths
            .iter()
            .all(|one| *one <= aere_wire::Desk::LINE_WINDOW)
    );
}

/// A program that takes nothing: what is typed waits here, up to a limit, and goes on in its order.
#[tokio::test]
async fn what_is_pasted_arrives_whole_and_in_order() {
    let mut two = Two::with_a_yes().await;
    let (there, id) = (two.id(1), Id::new());
    two.show(1, look(&there, "one", id)).await;
    two.did();
    two.all[1].room.is_slow = true;
    let pasted: String = (0..200_000).map(|n| format!("{n} ")).collect();
    assert!(two.use_it("one", typed(&pasted)).await);
    assert!(two.use_it("one", typed("end")).await);
    let huge = "x".repeat(17 * 1024 * 1024);
    assert!(!two.use_it("one", typed(&huge)).await);
    two.all[1].room.go_on().await;
    two.settle().await;
    let did = two.did();
    let typed: String = did
        .iter()
        .filter_map(|did| did.strip_prefix("type "))
        .collect();
    assert_eq!(typed.len(), pasted.len() + 3);
    assert!(typed == pasted + "end");
}

/// One that was added by its SSH address is opened from here, terminals too. The other way there is nothing.
#[tokio::test]
async fn one_over_ssh_has_terminals_here_and_none_the_other_way() {
    let mut two = added_over_ssh().await;
    let (there, id) = (two.id(1), Id::new());
    assert!(!two.terminals().is_allowed, "it was let in, no more");
    two.show(1, look(&there, "one", id)).await;
    assert_eq!(two.did(), [] as [&str; 0]);
    two.grant(TERMINAL).await;
    assert_eq!(two.did(), ["open 90x30", "use 90x30"]);

    // Here it is no device, so nothing can be allowed to it.
    let here = &mut two.all[0].room;
    assert!(!here.host.grant(&there, TERMINAL, here.now));
    assert!(!here.host.gate.grants(&there).terminal);

    // The line drops, and comes back the same way.
    two.write(id, "before ").await;
    drops(&mut two);
    two.write(id, "after").await;
    two.wait(5).await;
    let seen = two.told(1);
    assert_eq!((&*seen.new, &*seen.old), ("before ", "after"));
    assert!(two.use_it("one", typed("ls\r")).await);
    assert_eq!(two.did(), ["leave", "use 90x30", "type ls\r"]);

    // Taken out here, what this one opened is over there, and so is the yes. Whatever else is open there goes on.
    let theirs = shell(Id::new());
    two.engine().terminals().is_there(theirs.clone());
    two.settle().await;
    two.all[0].others.remove(&there);
    two.settle().await;
    assert!(!two.use_it("one", typed("no")).await);
    assert_eq!(two.engine().terminals().all_ids(), [theirs.id]);
    let here = two.id(0);
    let gate = &two.all[1].room.host.gate;
    assert!(!gate.grants(&here).terminal);
    assert_eq!(gate.devices().len(), 1, "it may come in as before");
}

/// Today's Mac app doesn't take back its yes then. What was opened from here is closed one by one.
#[tokio::test]
async fn what_was_opened_from_here_is_closed_before_the_machine_goes() {
    let mut two = added_over_ssh().await;
    two.grant(TERMINAL).await;
    let (there, id) = (two.id(1), Id::new());
    two.show(1, look(&there, "one", id)).await;
    let theirs = shell(Id::new());
    two.engine().terminals().is_there(theirs.clone());
    two.settle().await;
    two.show(
        2,
        TerminalLook {
            is_known: true,
            ..look(&there, "two", theirs.id)
        },
    )
    .await;
    two.all[0].others.close_own_terminals(&there);
    two.settle().await;
    assert_eq!(two.engine().terminals().all_ids(), [theirs.id]);
    assert!(two.terminals().is_allowed);
}

/// Taken out there and let in again by another six digits: it has no terminal any more.
#[tokio::test]
async fn a_yes_over_ssh_doesnt_outlive_the_machine_it_was_for() {
    let mut two = added_over_ssh().await;
    two.grant(TERMINAL).await;
    let there = two.id(1);
    two.show(1, look(&there, "one", Id::new())).await;
    let here = two.id(0);
    let room = &mut two.all[1].room;
    room.host.remove(&here, room.now);
    two.settle().await;
    assert!(two.engine().terminals().all_ids().is_empty());
    two.did();
    two.wait(70).await;
    assert!(!two.is_asked(1), "nobody is asked by itself");
    asks_after_a_try_again(&mut two).await;
    two.wait(70).await;
    assert!(!two.terminals().is_allowed);
    assert!(!two.use_it("one", typed("no")).await);
    assert_eq!(two.did(), [] as [&str; 0]);
}

/// The machine with the shells is connected from there, both ways now. That lets this one in anew, which is no yes to a terminal: also one
/// that is open is over at once, though nobody here says another word.
#[tokio::test]
async fn connecting_both_ways_from_there_ends_the_terminal_that_was_open() {
    let mut two = added_over_ssh().await;
    two.grant(TERMINAL).await;
    let there = two.id(1);
    two.show(1, look(&there, "one", Id::new())).await;
    two.did();
    two.press_connect(1);
    two.settle().await;
    assert!(two.is_asked(0));
    two.answer_there(0, true).await;
    two.answer_here(1, true).await;
    assert!(two.engine().terminals().all_ids().is_empty());
    two.wait(70).await;
    assert!(!shown(&two, 0)[0].is_one_way);
    assert!(!two.terminals().is_allowed, "and it knows");
    assert!(!two.use_it("one", typed("no")).await);
    let did = two.did();
    let used = |did: &String| did.starts_with("open") || did.starts_with("type");
    assert!(!did.iter().any(used), "{did:?}");
}
