//! Two uses of one line, one each way.

use aere_secure::{DirectLine, Heard, MAX_STRANGER_ASKS, Over, Problem, Said, Side};
use aere_wire::DirectWord;

struct Pair {
    dials: DirectLine,
    listens: DirectLine,
}

impl Pair {
    fn new() -> Self {
        Self {
            dials: DirectLine::new(Side::Dials),
            listens: DirectLine::new(Side::Listens),
        }
    }

    fn open() -> Self {
        let mut pair = Self::new();
        assert_eq!(pair.flow(), (vec![Heard::Opened], vec![Heard::Opened]));
        pair
    }

    /// Carries everything over, both ways, until nobody says anything more. What each heard: the one that dialled, the other.
    fn flow(&mut self) -> (Vec<Heard>, Vec<Heard>) {
        let (mut at_dials, mut at_listens) = (Vec::new(), Vec::new());
        loop {
            let (there, back) = (self.dials.outgoing(), self.listens.outgoing());
            if there.is_empty() && back.is_empty() {
                return (at_dials, at_listens);
            }
            self.listens.take(&there);
            at_listens.extend(std::iter::from_fn(|| self.listens.next_heard()));
            self.dials.take(&back);
            at_dials.extend(std::iter::from_fn(|| self.dials.next_heard()));
        }
    }
}

fn ours(line: &str) -> Heard {
    Heard::Ours(Said::Line(line.into()))
}

fn theirs(line: &str) -> Heard {
    Heard::Theirs(Said::Line(line.into()))
}

#[test]
fn two_uses_of_one_line_dont_touch_each_other() {
    let mut pair = Pair::new();
    assert!(!pair.dials.begin_use(), "not before it is open");
    assert_eq!(pair.flow(), (vec![Heard::Opened], vec![Heard::Opened]));
    assert_eq!(pair.dials.binding(), pair.listens.binding());
    assert!(!pair.dials.ask(b"nobody"), "not before it has begun");
    assert!(!pair.listens.answer(b"nobody"));

    assert!(pair.dials.begin_use());
    assert!(!pair.dials.begin_use(), "one use at a time");
    assert!(pair.dials.ask(b"open yours"));
    assert_eq!(pair.flow(), (vec![], vec![theirs("open yours")]));
    assert!(pair.listens.answer(b"here"));
    // The other way over the same line.
    assert!(pair.listens.begin_use());
    assert!(pair.listens.ask(b"and yours"));
    assert_eq!(pair.flow().0, [ours("here"), theirs("and yours")]);
    assert!(pair.dials.answer(b"mine"));
    assert_eq!(pair.flow(), (vec![], vec![ours("mine")]));

    // One is over; the other goes on.
    pair.dials.end_use();
    assert!(pair.dials.is_in_use());
    assert!(pair.listens.ask(b"still there"));
    let ended = vec![Heard::Theirs(Said::End)];
    assert_eq!(pair.flow(), (vec![theirs("still there")], ended));
    pair.dials.end_answering();
    assert_eq!(pair.flow().1, [Heard::Ours(Said::End)]);
    assert!(!pair.listens.is_in_use() && !pair.dials.is_in_use());
}

/// What the other side still said to the use before isn't taken for an answer to this one.
#[test]
fn a_late_answer_isnt_taken_for_this_uses() {
    let mut pair = Pair::open();
    assert!(pair.dials.begin_use() && pair.dials.ask(b"one"));
    pair.flow();
    pair.dials.end_use();
    assert!(pair.listens.answer(b"late"));
    assert!(pair.dials.begin_use() && pair.dials.ask(b"two"));
    let (at_dials, at_listens) = pair.flow();
    assert_eq!(at_dials, []);
    assert_eq!(at_listens, [Heard::Theirs(Said::End), theirs("two")]);
    assert!(pair.listens.answer(b"in time"));
    assert_eq!(pair.flow().0, [ours("in time")]);
}

#[test]
fn the_end_of_the_line_ends_both_uses_once() {
    type End = fn(&mut Pair);
    let ends: [(End, Over); 2] = [
        (|pair| pair.dials.socket_ended(), Over::Closed),
        (
            |pair| pair.dials.take(&[0; 40]),
            Over::Broken(Problem::Broken),
        ),
    ];
    for (end, why) in ends {
        let mut pair = Pair::open();
        assert!(pair.dials.begin_use() && pair.listens.begin_use());
        pair.flow();
        end(&mut pair);
        let heard: Vec<_> = std::iter::from_fn(|| pair.dials.next_heard()).collect();
        let over = [
            Heard::Ours(Said::End),
            Heard::Theirs(Said::End),
            Heard::Over(why),
        ];
        assert_eq!(heard, over);
        assert!(!pair.dials.is_open() && !pair.dials.is_in_use());
        assert!(!pair.dials.ask(b"nobody") && !pair.dials.begin_use());
        pair.dials.socket_ended();
        pair.dials.take(b"more");
        assert_eq!(pair.dials.next_heard(), None);
        assert!(pair.dials.outgoing().is_empty());
    }
}

/// What was said before the end still goes out, and whoever closed it hears nothing more.
#[test]
fn closing_it_here() {
    let mut pair = Pair::open();
    assert!(pair.dials.begin_use() && pair.dials.ask(b"bye"));
    pair.dials.close();
    pair.dials.socket_ended();
    assert_eq!(pair.dials.next_heard(), None);
    assert_eq!(pair.flow().1, [theirs("bye")]);
}

#[test]
fn words_are_heard_before_any_use() {
    let mut pair = Pair::open();
    let sign = "0123456789abcdef".to_owned();
    let words = [DirectWord::AreYou { sign }, DirectWord::WhoAreYou {}];
    for word in &words {
        pair.dials.say(word);
    }
    assert_eq!(pair.flow().1, words.map(Heard::Word));
}

/// A stranger could make this machine sign and answer for as long as the line holds.
#[test]
fn a_stranger_asks_only_so_often() {
    type Ask = fn(&mut DirectLine);
    let asks: [Ask; 2] = [
        |line| line.say(&DirectWord::WhoAreYou {}),
        |line| {
            line.end_use();
            assert!(line.begin_use());
        },
    ];
    for ask in asks {
        let mut pair = Pair::open();
        for _ in 0..MAX_STRANGER_ASKS {
            ask(&mut pair.dials);
        }
        pair.flow();
        assert!(pair.listens.is_open());
        ask(&mut pair.dials);
        let heard = pair.flow().1;
        assert_eq!(heard.last(), Some(&Heard::Over(Over::AsksTooMuch)));

        // One that is known may.
        let mut pair = Pair::open();
        assert!(pair.listens.is_now("somebody"));
        for _ in 0..3 * MAX_STRANGER_ASKS {
            ask(&mut pair.dials);
        }
        pair.flow();
        assert!(pair.listens.is_open());
    }
}

/// The second greeting on a line has to prove the same key as the first.
#[test]
fn a_line_belongs_to_one_machine() {
    let mut line = DirectLine::new(Side::Listens);
    assert_eq!(line.peer(), None);
    assert!(line.is_now("one"));
    assert!(line.is_now("one"));
    assert!(!line.is_now("two"));
    assert_eq!(line.peer(), Some("one"));
}

#[test]
fn what_is_said_isnt_printed() {
    assert_eq!(
        format!("{:?}", ours("between us")),
        "Ours(a line, 10 bytes)"
    );
}
